use std::process::Command;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::mock::{Mock, Response};
use crate::support::{
    Client, DataDir, case, check, each, get, list, named, status, step, text, with,
};

fn run(c: &Client, api: &Value, cases: &[Value]) -> Value {
    let _ = api;
    let suite = c.ok("save_test_suite", json!({"name": "s", "test_cases": cases}));
    let run = c.ok("run_test_suite", json!({"suite_id": suite["suite_id"]}));
    with(run, json!({"suite_id": suite["suite_id"]}))
}

fn request_with(step: Value, fields: Value) -> Value {
    let request = with(step["request"].clone(), fields);
    with(step, json!({ "request": request }))
}

#[test]
fn several_accounts() {
    let mock = Mock::start(|request| match &*request.path {
        "/login" => {
            let name = request.json()["name"].as_str().unwrap().to_string();
            Response::json(200, json!({})).header("Set-Cookie", &format!("sid={name}; Path=/"))
        }
        _ => {
            let shown = |name: &str| request.header(name).unwrap_or("-").to_string();
            Response::json(
                200,
                json!({"auth": shown("authorization"), "cookie": shown("cookie")}),
            )
        }
    });
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("a", &mock.url);
    let login = |fields: Value| c.ok("configure_auth", with(json!({"api_id": api}), fields));
    login(json!({"auth_type": "bearer", "credentials": {"token": "main-token-1"}}));
    login(
        json!({"auth_type": "bearer", "credentials": {"token": "other-token-1"},
                 "name": "other_user"}),
    );
    login(json!({"auth_type": "session", "credentials": {}, "name": "anna"}));
    login(json!({"auth_type": "session", "credentials": {}, "name": "ben"}));

    let who = |auth_as: Option<&str>, field: &str, expected: &str| {
        let step = get("/who", &[status(200), check(field, "equals", expected)]);
        request_with(step, json!({ "auth_as": auth_as }))
    };
    let sign_in = |name: &str| {
        let step = step("POST", "/login", &[status(200)]);
        request_with(step, json!({"auth_as": name, "body": {"name": name}}))
    };
    let cases = [
        case(
            &api,
            "headers",
            &[
                who(None, "body.auth", "Bearer main-token-1"),
                who(Some("other_user"), "body.auth", "Bearer other-token-1"),
                who(Some("default"), "body.auth", "Bearer main-token-1"),
            ],
        ),
        case(
            &api,
            "cookies",
            &[
                sign_in("anna"),
                sign_in("ben"),
                who(Some("anna"), "body.cookie", "sid=anna"),
                who(Some("ben"), "body.cookie", "sid=ben"),
                who(None, "body.cookie", "-"),
            ],
        ),
        case(&api, "unknown", &[who(Some("nobody"), "status", "200")]),
    ];
    let done = run(&c, &api, &cases);
    let found = |name: &str| named(&done["test_cases"], name)["status"].clone();
    assert_eq!(found("headers"), "passed", "{done:#}");
    assert_eq!(found("cookies"), "passed", "{done:#}");
    assert_ne!(found("unknown"), "passed");
    let details = c.ok("get_api_details", json!({"api_id": api}));
    let logins = &details["environments"][0]["logins"];
    let expected = json!(["default", "anna", "ben", "other_user"]);
    assert_eq!(*logins, expected, "{details:#}");
    assert!(!details.to_string().contains("other-token-1"));

    login(json!({"auth_type": "none", "credentials": {}, "name": "ben"}));
    let details = c.ok("get_api_details", json!({"api_id": api}));
    assert_eq!(list(&details["environments"][0]["logins"]).len(), 3);
}

#[test]
fn login_cookies() {
    let mock = Mock::start(|request| match &*request.path {
        "/login" => Response::json(200, json!({})).header("Set-Cookie", "sid=fresh; Path=/"),
        _ => Response::json(
            200,
            json!({"cookie": request.header("cookie").unwrap_or("-")}),
        ),
    });
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("a", &mock.url);
    let key = json!({"key": "stored", "name": "sid", "in": "cookie"});
    c.ok(
        "configure_auth",
        json!({"api_id": api, "auth_type": "api_key", "credentials": key}),
    );
    let sees = |cookie: &str| get("/who", &[check("body.cookie", "equals", cookie)]);
    let login = request_with(
        step("POST", "/login", &[status(200)]),
        json!({"use_auth": false}),
    );
    let cases = [
        case(&api, "stored", &[sees("sid=stored")]),
        case(
            &api,
            "fresh",
            &[sees("sid=stored"), login, sees("sid=fresh")],
        ),
    ];
    let done = run(&c, &api, &cases);
    assert_eq!(done["passed"], 2, "{done:#}");
}

#[test]
fn simultaneous_requests() {
    let uses = Mutex::new((0, 0));
    let mock = Mock::start(move |request| {
        let checked = {
            let uses = uses.lock().unwrap();
            match &*request.path {
                "/racy" => uses.0 == 0,
                _ => uses.1 == 0,
            }
        };
        thread::sleep(Duration::from_millis(40));
        let mut uses = uses.lock().unwrap();
        match &*request.path {
            "/racy" if checked => {
                uses.0 += 1;
                Response::json(201, json!({}))
            }
            "/safe" if uses.1 == 0 => {
                uses.1 += 1;
                Response::json(201, json!({}))
            }
            _ => Response::json(409, json!({})),
        }
    });
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("a", &mock.url);
    let once = |path: &str| {
        let assertions = [
            check("succeeded", "equals", 1),
            check("status", "in", [201, 409]),
        ];
        with(step("POST", path, &assertions), json!({"parallel": 6}))
    };
    let cases = [
        case(&api, "racy", &[once("/racy")]),
        case(&api, "safe", &[once("/safe")]),
    ];
    let done = run(&c, &api, &cases);
    let found = |name: &str| named(&done["test_cases"], name)["status"].clone();
    assert_eq!(found("racy"), "failed", "{done:#}");
    assert_eq!(found("safe"), "passed", "{done:#}");
    assert!(mock.log().len() == 12);
    let too_many = with(once("/safe"), json!({"parallel": 51}));
    let suite = json!({"name": "t", "test_cases": [case(&api, "many", &[too_many])]});
    c.fails("save_test_suite", suite, "50");
}

#[test]
fn checks_with_variables() {
    let mock = Mock::start(|request| match &*request.method {
        "POST" => Response::json(
            201,
            json!({"id": 7, "name": request.json()["name"], "tags": ["a", "b"]}),
        ),
        _ => Response::json(
            200,
            json!({"items": [{"id": 7, "name": "x"}], "total": 3, "code": "AB-12"}),
        ),
    });
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("a", &mock.url);
    let create = |isbn: &str| {
        let assertions = [
            status(201),
            check("body.name", "equals", "n-{{$unique}}"),
            check("body.tags", "length", 2),
            check("body.name", "matches", "^n-{{$unique}}$"),
        ];
        let made = request_with(
            step("POST", "/items", &assertions),
            json!({"body": {"name": "n-{{$unique}}", "isbn": isbn}}),
        );
        with(
            made,
            json!({"extract": {"id": "body.id", "sent": "request.body.isbn"}}),
        )
    };
    let read = |assertions: &[Value]| get("/items/{{id}}", assertions);
    let good = case(
        &api,
        "good",
        &[
            create("{{$digits:13}}"),
            read(&[
                check("body.items[0].id", "equals", "{{id}}"),
                check("body.total", "greater_than", 2),
                check("body.code", "matches", "^[A-Z]{2}-\\d+$"),
                check("body.code", "not_matches", "{{sent}}"),
                check("body.items", "length", 1),
            ]),
        ],
    );
    let bad = case(
        &api,
        "bad",
        &[
            create("1"),
            read(&[
                check("body.total", "equals", "{{id}}"),
                check("body.total", "greater_than", 3),
                check("body.code", "not_matches", "AB"),
                check("body.items", "length", 2),
            ]),
        ],
    );
    let done = run(&c, &api, &[good.clone(), bad]);
    let of = |name: &str| named(&done["test_cases"], name).clone();
    assert_eq!(of("good")["status"], "passed", "{done:#}");
    assert_eq!(of("bad")["status"], "failed");
    let details = c.ok(
        "get_failure_details",
        json!({"test_case_id": of("bad")["test_case_id"]}),
    );
    let failed = details.to_string();
    for part in ["greater_than", "not_matches", "length"] {
        assert!(failed.contains(part), "{part}: {failed}");
    }
    let sent = mock.log()[0].json();
    let isbn = text(&sent["isbn"]);
    assert!(isbn.len() == 13 && isbn.chars().all(|c| c.is_ascii_digit()));

    let wrong = get("/items", &[check("body.code", "matches", "(")]);
    let wrong = json!({"name": "w", "test_cases": [case(&api, "w", &[wrong])]});
    c.fails("save_test_suite", wrong, "pattern is not valid");

    let suite = c.ok(
        "save_test_suite",
        json!({"name": "exported", "test_cases": [good]}),
    );
    let exported = c.ok(
        "export_postman_collection",
        json!({"suite_id": suite["suite_id"]}),
    );
    let Ok(newman) = Command::new("newman")
        .arg("run")
        .arg(text(&exported["path"]))
        .output()
    else {
        return;
    };
    let shown = String::from_utf8_lossy(&newman.stdout);
    assert!(newman.status.success(), "{shown}");
}

fn notes_spec() -> Value {
    let note = json!({"type": "object", "required": ["title", "size"], "properties": {
        "title": {"type": "string", "minLength": 1, "maxLength": 80},
        "size": {"type": "integer", "minimum": 0, "maximum": 10},
        "tag": {"type": "string"}}});
    json!({"openapi": "3.0.3", "info": {"title": "N", "version": "1"}, "paths": {
        "/notes": {"post": {
            "requestBody": {"required": true, "content": {"application/json": {"schema": note}}},
            "responses": {
                "201": {"description": "ok", "content": {"application/json": {"schema": note}}},
                "422": {"description": "refused"}}}},
        "/plain": {"get": {"responses": {"200": {"description": "ok"}}}}}})
}

fn notes() -> Mock {
    Mock::start(|request| {
        if request.path == "/openapi.json" {
            return Response::json(200, notes_spec());
        }
        let body = request.json();
        let (Some(title), Some(size)) = (body["title"].as_str(), body["size"].as_i64()) else {
            return Response::json(422, json!({}));
        };
        if title.contains('\\') || body["tag"].as_str().is_some_and(|tag| tag.contains('%')) {
            return Response::json(500, json!({"error": "syntax error"}));
        }
        if title.is_empty() || title.chars().count() > 80 || size < 0 {
            return Response::json(422, json!({}));
        }
        match size {
            3 => Response::json(202, json!({})),
            4 => Response::json(201, json!({"title": title, "size": "4"})),
            _ => Response::json(201, body),
        }
    })
}

#[test]
fn replies_that_differ_from_the_document() {
    let (root, mock) = (DataDir::new(), notes());
    let c = Client::start(&root);
    let api = c.register("n", &mock.url);
    c.ok("discover_api", json!({"api_id": api}));
    let send = |size: i64| {
        let step = step("POST", "/notes", &[check("status", "less_than", 300)]);
        request_with(step, json!({"body": {"title": "a", "size": size}}))
    };
    let cases: Vec<_> = [1, 3, 4, 4]
        .iter()
        .enumerate()
        .map(|(index, size)| case(&api, &format!("{index}"), &[send(*size)]))
        .collect();
    let done = run(&c, &api, &cases);
    assert_eq!(done["passed"], 4, "{done:#}");
    let problems = list(&done["spec_problems"]);
    assert_eq!(problems.len(), 2, "{problems:#?}");
    let shown = done["spec_problems"].to_string();
    assert!(
        shown.contains("202") && shown.contains("body.size"),
        "{shown}"
    );
}

#[test]
fn fuzzing() {
    let (root, mock) = (DataDir::new(), notes());
    let c = Client::start(&root);
    let api = c.register("n", &mock.url);
    c.ok("discover_api", json!({"api_id": api}));
    let ids = c.endpoints(&api);
    let settings = json!({"endpoint_id": ids["POST /notes"], "requests": 150, "seed": 5});
    let found = c.ok("fuzz_endpoint", settings.clone());
    assert_eq!(found["seed"], 5);
    let findings = list(&found["findings"]);
    let one = |kind: &str, field: &str| {
        findings
            .iter()
            .find(|finding| {
                finding["kind"] == kind && text(&finding["summary"]).contains(&format!("{field} "))
            })
            .unwrap_or_else(|| panic!("no {kind} at {field}: {found:#}"))
    };
    let crash = one("server_error", "body title");
    assert_eq!(crash["reproducible"], true);
    assert_eq!(crash["request"]["body"]["size"], 1);
    assert!(crash["request"]["body"].get("tag").is_none(), "{crash:#}");
    one("server_error", "body tag");
    one("accepted_invalid", "body size");
    assert!(found.to_string().len() < 12_000);

    let sent = |from: usize| -> Vec<String> {
        let requests = mock.log();
        let mut bodies: Vec<_> = requests[from..].iter().map(|r| r.body.clone()).collect();
        bodies.sort();
        bodies
    };
    let first = sent(1);
    let before = mock.log().len();
    let again = c.ok("fuzz_endpoint", settings.clone());
    assert_eq!(first, sent(before));
    assert_eq!(
        each(&found["findings"], "summary"),
        each(&again["findings"], "summary")
    );

    let done = run(&c, &api, &[again["batch_id"].clone()]);
    assert_eq!(done["passed"], 0, "{done:#}");
    let saved = list(&done["test_cases"]).len();
    let drafts = list(&again["findings"]).iter();
    assert_eq!(saved, drafts.filter(|f| f["draft_id"].is_string()).count());

    c.fails(
        "fuzz_endpoint",
        json!({"endpoint_id": ids["GET /plain"]}),
        "no parameters or body",
    );
    let details = c.ok("get_api_details", json!({"api_id": api}));
    let environment = &details["environments"][0]["id"];
    c.ok(
        "update_environment",
        json!({"api_id": api, "environment_id": environment, "protected": true}),
    );
    c.fails("fuzz_endpoint", settings.clone(), "protected");
    c.ok(
        "fuzz_endpoint",
        with(settings, json!({"allow_protected": true, "requests": 10})),
    );
}
