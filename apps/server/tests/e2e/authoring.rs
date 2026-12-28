use std::collections::BTreeSet;
use std::fs;
use std::process::Command;
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::mock::{Mock, Request, Response};
use crate::support::{
    Client, DataDir, case, check, each, get, list, named, status, step, test_data, text, with,
};

fn wide_spec() -> Value {
    let field = json!({"type": "string", "minLength": 2, "maxLength": 9_000});
    let mut paths = json!({});
    for index in 0..5 {
        paths[format!("/things{index}")] = json!({"post": {
            "requestBody": {"required": true, "content": {"application/json": {"schema": {
                "type": "object", "required": ["title", "text", "email"], "properties": {
                    "title": field, "text": field, "note": field,
                    "email": {"type": "string", "format": "email"}}}}}},
            "responses": {"201": {"description": "ok"}, "422": {"description": "refused"}}}});
    }
    json!({"openapi": "3.0.3", "info": {"title": "Wide", "version": "1"}, "paths": paths})
}

fn wide() -> Mock {
    Mock::start(|request| match &*request.path {
        "/openapi.json" => Response::json(200, wide_spec()),
        _ => {
            let body = request.json();
            let fits = |name: &str| {
                let length = body[name].as_str().map(|text| text.chars().count());
                length.is_some_and(|length| (2..=9_000).contains(&length))
            };
            let is_email = body["email"].as_str().is_some_and(|e| {
                e.split_once('@')
                    .is_some_and(|(name, host)| !name.is_empty() && host.contains('.'))
            });
            let note = body.get("note").is_none() || fits("note");
            let known = body.as_object().is_some_and(|fields| {
                let names = ["title", "text", "note", "email"];
                fields.keys().all(|name| names.contains(&name.as_str()))
            });
            let valid = fits("title") && fits("text") && note && known && is_email;
            Response::json(if valid { 201 } else { 422 }, json!({"id": 1}))
        }
    })
}

#[test]
fn many_cases_in_one_batch() {
    let (root, mock) = (DataDir::new(), wide());
    let c = Client::start(&root);
    let api = c.register("wide", &mock.url);
    c.ok("discover_api", json!({"api_id": api}));
    let endpoints: Vec<_> = c.endpoints(&api).into_keys().collect();
    let made = c.ok(
        "generate_test_cases",
        json!({"api_id": api, "endpoints": endpoints, "test_types": ["happy_path", "edge_case"]}),
    );
    let total = made["total"].as_u64().unwrap();
    assert!(total >= 128, "{total}");
    let listed = list(&made["test_cases"]);
    assert_eq!(listed.len() as u64, total);
    let size = made.to_string().len() as u64;
    assert!(size * 128 / total <= 25_000, "{size} bytes for {total}");

    let batch = &made["batch_id"];
    let left_out = &listed[0];
    let page = c.ok("get_generated_tests", json!({"ids": [batch], "limit": 5}));
    assert_eq!(
        (list(&page["test_cases"]).len(), &page["next_offset"]),
        (5, &json!(5))
    );
    let one = c.ok(
        "get_generated_tests",
        json!({"ids": [left_out["draft_id"]]}),
    );
    assert_eq!(one["test_cases"][0]["name"], left_out["name"]);
    assert_eq!(one["next_offset"], Value::Null);
    c.fails(
        "get_generated_tests",
        json!({"ids": ["batch-nope"]}),
        "batch-nope",
    );
    c.fails(
        "save_test_suite",
        json!({"name": "none", "test_cases": [left_out["draft_id"]], "exclude": [left_out["draft_id"]]}),
        "Nothing is left",
    );

    let saved = c.ok(
        "save_test_suite",
        json!({"name": "wide", "test_cases": [batch], "exclude": [left_out["draft_id"]]}),
    );
    assert_eq!(saved["test_case_count"], total - 1);
    assert!(saved.get("test_cases").is_none() && saved.to_string().len() < 2000);
    let suite_id = &saved["suite_id"];
    let all = c.ok(
        "list_test_suites",
        json!({"api_id": api, "suite_id": suite_id}),
    );
    let cases = &all[0]["test_cases"];
    assert_eq!(list(cases).len() as u64, total - 1);
    assert!(!each(cases, "name").contains(&left_out["name"]));

    let run = c.ok("run_test_suite", json!({"suite_id": suite_id}));
    assert_eq!(
        (&run["passed"], &run["failed"]),
        (&json!(total - 1), &json!(0)),
        "{run}"
    );
    assert_eq!(run["passed_not_listed"], total - 1);
    assert_eq!(run["test_cases"], json!([]));
    let results = c.ok(
        "get_test_results",
        json!({"execution_id": run["execution_id"], "all_cases": true}),
    );
    assert_eq!(list(&results["test_cases"]).len() as u64, total - 1);
    let bodies: Vec<_> = mock.log().iter().map(|request| request.json()).collect();
    let emails: Vec<_> = bodies
        .iter()
        .filter_map(|body| body["email"].as_str())
        .filter(|email| email.ends_with("@example.com"))
        .collect();
    let different: BTreeSet<_> = emails.iter().collect();
    assert_eq!(different.len(), emails.len());
    let longest = bodies.iter().filter_map(|body| body["text"].as_str());
    assert_eq!(longest.map(str::len).max(), Some(9_001));

    let gone = &cases[0]["test_case_id"];
    let deleted = c.ok("delete_test_case", json!({"test_case_id": gone}));
    assert_eq!(deleted["also_deleted"]["step_results"], 1);
    c.fails("get_test_case", json!({"test_case_id": gone}), "");
    let left = c.ok(
        "list_test_suites",
        json!({"api_id": api, "suite_id": suite_id}),
    );
    assert_eq!(left[0]["test_case_count"], total - 2);
}

#[test]
fn built_in_variables() {
    let (root, mock) = (
        DataDir::new(),
        Mock::start(|_| Response::json(200, json!({}))),
    );
    let c = Client::start(&root);
    let api = c.register("echo", &mock.url);
    let body = json!({
        "email": "{{$email}}", "name": "n-{{$unique}}", "short": "{{$unique:5}}",
        "long": "{{$unique:40}}", "id": "{{$uuid}}", "text": "{{$repeat:é:300}}"
    });
    let first = with(
        step("POST", "/a", &[status(200)]),
        json!({
            "request": {"method": "POST", "url": "/a", "body": body},
            "extract": {"address": "request.body.email"}
        }),
    );
    let second = with(
        step("POST", "/b", &[status(200)]),
        json!({
            "request": {"method": "POST", "url": "/b", "body": {"email": "{{$email}}", "same": "{{address}}"}}
        }),
    );
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "s", "test_cases": [case(&api, "one", &[first.clone(), second]),
                                             case(&api, "two", &[first])]}),
    );
    assert_eq!(suite["requires_variables"], json!([]));
    let ids = json!({"suite_id": suite["suite_id"]});
    let run = c.ok("run_test_suite", ids.clone());
    assert_eq!(run["passed"], 2, "{run}");
    let sent: Vec<_> = mock.log().iter().map(Request::json).collect();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0]["email"], sent[1]["email"]);
    assert_eq!(sent[0]["email"], sent[1]["same"]);
    for name in ["email", "name", "short", "long", "id"] {
        assert_ne!(sent[0][name], sent[2][name], "{name}");
    }
    assert_eq!(text(&sent[0]["short"]).len(), 5);
    assert_eq!(text(&sent[0]["long"]).len(), 40);
    assert_eq!(text(&sent[0]["text"]), "é".repeat(300));

    let exported = c.ok("export_postman_collection", ids);
    let collection: Value =
        serde_json::from_str(&fs::read_to_string(text(&exported["path"])).unwrap()).unwrap();
    let schema = fs::read_to_string(test_data("postman-collection-2.1.schema.json")).unwrap();
    let schema = jsonschema::validator_for(&serde_json::from_str(&schema).unwrap()).unwrap();
    assert!(schema.is_valid(&collection));
    let collection = collection.to_string();
    assert!(!collection.contains("{{$email}}") && !collection.contains("$repeat"));
    assert!(collection.contains("{{endprobe_email__json}}"));

    let newman = Command::new("newman")
        .arg("run")
        .arg(text(&exported["path"]))
        .output();
    let Ok(newman) = newman else {
        eprintln!("Newman is not installed, so the exported collection was not run.");
        return;
    };
    assert!(newman.status.success(), "{newman:?}");
    let sent: Vec<_> = mock.log()[3..].iter().map(Request::json).collect();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0]["email"], sent[1]["same"]);
    assert_eq!(sent[0]["email"], sent[1]["email"]);
    assert_ne!(sent[0]["email"], sent[2]["email"]);
    assert_eq!(text(&sent[0]["short"]).len(), 5);
    assert_eq!(text(&sent[0]["long"]).len(), 40);
    assert_eq!(text(&sent[0]["id"]).len(), 36);
    assert_eq!(text(&sent[0]["text"]), "é".repeat(300));
}

#[test]
fn cookies_between_steps() {
    let mock = Mock::start(|request| match &*request.path {
        "/login" => Response::json(200, json!({}))
            .header("Set-Cookie", "sid=abc123; Path=/; HttpOnly")
            .header("Set-Cookie", "theme=dark"),
        "/logout" => Response::empty(204).header("Set-Cookie", "sid=; Max-Age=0; Path=/"),
        _ => {
            let sent = request.header("cookie").unwrap_or_default();
            let known = sent.split("; ").any(|cookie| cookie == "sid=abc123");
            Response::json(if known { 200 } else { 401 }, json!({}))
        }
    });
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("cookies", &mock.url);
    let without = with(
        get("/me", &[status(401)]),
        json!({
        "request": {"method": "GET", "url": "/me", "use_auth": false}}),
    );
    let login = step(
        "POST",
        "/login",
        &[status(200), check("cookies.sid", "equals", "abc123")],
    );
    let session = case(
        &api,
        "session",
        &[
            get("/me", &[status(401)]),
            login,
            get("/me", &[status(200)]),
            without,
            step("POST", "/logout", &[status(204)]),
            get("/me", &[status(401)]),
        ],
    );
    let next = case(&api, "next", &[get("/me", &[status(401)])]);
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "s", "test_cases": [session, next]}),
    );
    let run = c.ok("run_test_suite", json!({"suite_id": suite["suite_id"]}));
    assert_eq!(run["passed"], 2, "{run}");
}

#[test]
fn protected_environments() {
    let (root, mock) = (
        DataDir::new(),
        Mock::start(|_| Response::json(200, json!({}))),
    );
    let c = Client::start(&root);
    let api = c.register("shop", &mock.url);
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "s", "test_cases": [case(&api, "a", &[get("/a", &[status(200)])])]}),
    );
    let case_id = &suite["test_cases"][0]["test_case_id"];
    let live = c.ok(
        "register_environment",
        json!({"api_id": api, "name": "eu-prod", "base_url": mock.url}),
    );
    let staging = c.ok(
        "register_environment",
        json!({"api_id": api, "name": "product-demo", "base_url": mock.url}),
    );
    let details = c.ok("get_api_details", json!({"api_id": api}));
    let is_protected = |name: &str| named(&details["environments"], name)["is_protected"].clone();
    assert_eq!(is_protected("eu-prod"), true);
    assert_eq!(is_protected("product-demo"), false);

    let id = |made: &Value| {
        made["environment_id"]
            .as_str()
            .or(made["id"].as_str())
            .unwrap()
            .to_string()
    };
    let run = json!({"suite_id": suite["suite_id"], "environment_id": id(&live)});
    c.fails("run_test_suite", run.clone(), "protected");
    let load = json!({"test_case_id": case_id, "environment_id": id(&live), "virtual_users": 1, "duration_seconds": 1});
    c.fails("run_load_test", load, "protected");
    assert!(mock.log().is_empty());
    let allowed = c.ok(
        "run_test_suite",
        with(run.clone(), json!({"allow_protected": true})),
    );
    assert_eq!(allowed["passed"], 1);
    c.fails(
        "rerun_failed_tests",
        json!({"execution_id": allowed["execution_id"]}),
        "",
    );

    c.ok(
        "switch_environment",
        json!({"api_id": api, "environment_id": id(&staging)}),
    );
    let one = json!({"test_case_id": case_id});
    c.ok("run_test_case", one.clone());
    c.ok(
        "update_environment",
        json!({"api_id": api, "environment_id": id(&staging), "protected": true}),
    );
    c.fails("run_test_case", one, "protected");
    c.ok(
        "update_environment",
        json!({"api_id": api, "environment_id": id(&live), "protected": false}),
    );
    c.ok("run_test_suite", run);
}

#[test]
fn causes_that_are_not_defects() {
    let mock = Mock::start(|request| match &*request.path {
        "/taken" => Response::json(409, json!({})),
        _ => Response::json(429, json!({})),
    });
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("busy", &mock.url);
    let cases = [
        case(&api, "taken", &[step("POST", "/taken", &[status(201)])]),
        case(&api, "limit", &[get("/limit", &[status(200)])]),
    ];
    let suite = c.ok("save_test_suite", json!({"name": "s", "test_cases": cases}));
    let run = c.ok("run_test_suite", json!({"suite_id": suite["suite_id"]}));
    let found = c.ok(
        "analyze_failure",
        json!({"execution_id": run["execution_id"]}),
    );
    let found = found.to_string();
    assert!(found.contains("test_data_conflict") && found.contains("rate_limited"));
    assert!(!found.contains("\"likely_api_defect\":true"), "{found}");
}

#[test]
fn coverage_of_each_step() {
    let spec = json!({"openapi": "3.0.3", "info": {"title": "C", "version": "1"},
        "security": [{"bearer": []}],
        "components": {"securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}}},
        "paths": {
            "/logout": {"post": {"responses": {"204": {"description": "ok"}}}},
            "/me": {"get": {"responses": {"200": {"description": "ok"}}}},
            "/other": {"get": {"responses": {"200": {"description": "ok"}}}}}});
    let signed_out = Mutex::new(false);
    let mock = Mock::start(move |request| match &*request.path {
        "/openapi.json" => Response::json(200, spec.clone()),
        "/logout" => {
            *signed_out.lock().unwrap() = true;
            Response::empty(204)
        }
        "/me" if *signed_out.lock().unwrap() => Response::json(401, json!({})),
        _ => Response::json(200, json!({})),
    });
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("c", &mock.url);
    c.ok("discover_api", json!({"api_id": api}));
    let flow = with(
        case(
            &api,
            "old token",
            &[
                step("POST", "/logout", &[status(204)]),
                get("/me", &[status(401)]),
            ],
        ),
        json!({"test_type": "security"}),
    );
    let wrong = case(&api, "wrong", &[get("/other", &[status(204)])]);
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "s", "test_cases": [flow, wrong]}),
    );
    let coverage = || c.ok("get_test_coverage", json!({"api_id": api}));
    let before = coverage();
    assert_eq!(list(&before["never_run"]).len(), 3);
    assert_eq!(before["failing"], json!([]));
    let partly = list(&before["partly_tested"]);
    let missing = |endpoint: &str| {
        let found = partly.iter().find(|entry| entry["endpoint"] == endpoint);
        found
            .map(|entry| entry["missing_test_types"].to_string())
            .unwrap_or_default()
    };
    assert!(!missing("POST /logout").contains("happy_path"));
    assert!(missing("GET /me").contains("happy_path"));
    assert!(!missing("GET /me").contains("security"));

    c.ok("run_test_suite", json!({"suite_id": suite["suite_id"]}));
    let after = coverage();
    assert_eq!(after["never_run"], json!([]));
    assert_eq!(after["failing"], json!(["GET /other"]));
}
