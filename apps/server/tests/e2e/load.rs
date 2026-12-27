use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::mock::{Mock, Response};
use crate::support::{Client, DataDir, NOWHERE, case, check, count, get, list, status, step, with};

const SESSION: &str = "session-SECRET-1234";

fn shop() -> Mock {
    let served = Arc::new(AtomicUsize::new(0));
    Mock::keep_alive(move |request| {
        let signed_in = request.header("x-session") == Some(SESSION);
        match &*request.path {
            "/token" => Response::json(200, json!({"access_token": "oauth-token-123"})),
            "/login" => Response::json(200, json!({"token": SESSION})),
            "/logout" => Response::empty(204),
            _ if !signed_in => Response::json(401, json!({})),
            "/items" => Response::json(201, json!({"id": served.fetch_add(1, Ordering::SeqCst)})),
            path if path.starts_with("/items/") => {
                thread::sleep(Duration::from_millis(20));
                Response::json(200, json!({"id": 1}))
            }
            _ => Response::json(500, json!({"token": SESSION})),
        }
    })
}

fn signed_in(step: Value) -> Value {
    let mut step = step;
    step["request"]["headers"] = json!({"X-Session": "{{session}}"});
    step
}

fn save(c: &Client, api: &Value) -> Vec<Value> {
    let login = with(
        step("POST", "/login", &[status(200)]),
        json!({"extract": {"session": "body.token"}}),
    );
    let create = with(
        signed_in(step("POST", "/items", &[status(201)])),
        json!({"extract": {"item": "body.id"}}),
    );
    let read = signed_in(get("/items/{{item}}", &[status(200)]));
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "load", "test_cases": [
            with(case(api, "log in", &[login]), json!({"phase": "setup"})),
            case(api, "create and read", &[create, read]),
            case(api, "broken", &[signed_in(get("/broken", &[status(200)]))]),
            case(api, "wrong body", &[signed_in(get("/items/1", &[check("body.token", "exists", true)]))]),
            case(api, "unknown variable", &[get("/{{nope}}", &[])]),
            with(case(api, "log out", &[step("POST", "/logout", &[status(204)])]), json!({"phase": "cleanup"})),
        ]}),
    );
    let ids = list(&suite["test_cases"]).iter();
    ids.map(|case| case["test_case_id"].clone()).collect()
}

#[test]
fn load_is_measured() {
    let (root, mock) = (DataDir::new(), shop());
    let c = Client::start(&root);
    let api = c.register("shop", &mock.url);
    c.ok(
        "configure_auth",
        json!({"api_id": api, "auth_type": "oauth2", "credentials": {
            "token_url": format!("{}/token", mock.url), "client_id": "c", "client_secret": "s3cret-value"}}),
    );
    let cases = save(&c, &api);
    let run = |case: &Value, more: Value| {
        let base = json!({"test_case_id": case, "virtual_users": 4, "duration_seconds": 1.5});
        c.ok("run_load_test", with(base, more))
    };

    let limits = json!({"p95_ms": 2000, "max_error_rate": 0, "min_requests_per_second": 5});
    let done = run(&cases[1], json!({"thresholds": limits}));
    assert_eq!(
        (&done["status"], &done["passed"]),
        (&json!("completed"), &json!(true)),
        "{done}"
    );
    let summary = &done["summary"];
    let log = mock.log();
    let seen = |path: &str| {
        log.iter()
            .filter(|request| request.path.starts_with(path))
            .count()
    };
    assert_eq!(summary["requests"], seen("/items"));
    assert_eq!((seen("/login"), seen("/logout")), (1, 1));
    assert!(
        seen("/token") <= 3,
        "one token is shared, got {}",
        seen("/token")
    );
    assert!(seen("/items") > 40, "{}", seen("/items"));
    assert!(
        mock.connections() < 15,
        "{} connections",
        mock.connections()
    );
    let (first, second) = (&summary["steps"][0], &summary["steps"][1]);
    assert_eq!(first["requests"], summary["status_counts"]["201"]);
    assert!(
        second["latency_ms"]["p50"].as_f64() >= Some(20.0),
        "{second}"
    );
    assert!(summary["iterations_passed"].as_u64() > Some(10));
    assert_eq!(summary["notes"], json!([]));

    let failed = run(
        &cases[2],
        json!({"duration_seconds": 1, "max_requests_per_second": 20, "thresholds": {"max_error_rate": 0.1}}),
    );
    assert_eq!(
        (&failed["status"], &failed["passed"]),
        (&json!("completed"), &json!(false))
    );
    let summary = &failed["summary"];
    assert_eq!(summary["error_rate"], 1.0);
    let requests = summary["requests"].as_u64().unwrap();
    assert!((15..=22).contains(&requests), "{requests} requests");
    let error = &summary["top_errors"][0];
    assert_eq!(
        error["message"],
        "GET /broken: expected status equals 200, got 500"
    );
    assert_eq!(error["count"], requests);
    assert!(!failed.to_string().contains(SESSION));

    let wrong = run(
        &cases[3],
        json!({"duration_seconds": 1, "virtual_users": 1}),
    );
    assert_eq!(wrong["passed"], Value::Null);
    assert_eq!(
        wrong["summary"]["status_counts"]["200"],
        wrong["summary"]["failed"]
    );

    let unsent = run(&cases[4], json!({}));
    assert_eq!(unsent["status"], "failed");
    assert!(
        unsent["error"]
            .to_string()
            .contains("Unknown variable {{nope}}"),
        "{unsent}"
    );

    for (case, more, problem) in [
        (&cases[0], json!({}), "phase test"),
        (&cases[1], json!({"virtual_users": 51}), "virtual_users"),
        (
            &cases[1],
            json!({"duration_seconds": 301}),
            "duration_seconds",
        ),
        (
            &cases[1],
            json!({"duration_seconds": 1, "ramp_up_seconds": 1}),
            "shorter",
        ),
    ] {
        c.fails(
            "run_load_test",
            with(json!({"test_case_id": case}), more),
            problem,
        );
    }

    let listed = c.ok("list_load_tests", json!({"api_id": api}));
    assert_eq!(list(&listed).len(), 4);
    assert_eq!(listed[3]["p95_ms"], done["summary"]["latency_ms"]["p95"]);
    let shown = c.ok(
        "get_load_test_results",
        json!({"load_test_id": done["load_test_id"]}),
    );
    assert_eq!(shown, done);
    assert_eq!(count(&root.database(), "step_results"), 0);
    let cleared = c.ok(
        "clear_history",
        json!({"older_than_days": 0, "api_id": api}),
    );
    assert_eq!(cleared["load_tests"], 4);
}

#[test]
fn load_is_stopped() {
    let (root, mock) = (DataDir::new(), shop());
    let c = Client::start(&root);
    let api = c.register("shop", &mock.url);
    let cases = save(&c, &api);
    let start = json!({"test_case_id": cases[1], "duration_seconds": 60, "wait_seconds": 0.5});
    let running = c.ok("run_load_test", start.clone());
    assert_eq!(
        (&running["status"], &running["summary"]),
        (&json!("running"), &Value::Null)
    );
    c.fails("run_load_test", start.clone(), "Another load test");
    let suite = c.ok("list_test_suites", json!({"api_id": api}))[0]["suite_id"].take();
    c.fails(
        "delete_test_suite",
        json!({"suite_id": suite}),
        "stop_load_test",
    );

    let began = Instant::now();
    let this = json!({"load_test_id": running["load_test_id"]});
    let stopped = c.ok("stop_load_test", this.clone());
    assert!(began.elapsed() < Duration::from_secs(4));
    assert_eq!(stopped["status"], "cancelled");
    assert!(
        stopped["summary"]["requests"].as_u64() > Some(0),
        "{stopped}"
    );
    assert_eq!(mock.last().path, "/logout");
    let sent = mock.log().len();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(mock.log().len(), sent);

    let abandoned = c.ok("run_load_test", start);
    drop(c);
    let c = Client::start(&root);
    let abandoned = json!({"load_test_id": abandoned["load_test_id"]});
    assert_eq!(
        c.ok("get_load_test_results", abandoned)["status"],
        "cancelled"
    );
}

#[test]
fn load_without_a_server() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("gone", NOWHERE);
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "s", "test_cases": [case(&api, "a", &[get("/", &[])])]}),
    );
    let began = Instant::now();
    let done = c.ok(
        "run_load_test",
        json!({"test_case_id": suite["test_cases"][0]["test_case_id"], "duration_seconds": 30}),
    );
    assert!(began.elapsed() < Duration::from_secs(10));
    assert_eq!(done["status"], "failed");
    assert!(
        done["error"].to_string().contains("Stopped early"),
        "{done}"
    );
    assert_eq!(done["summary"]["latency_ms"], Value::Null);
}
