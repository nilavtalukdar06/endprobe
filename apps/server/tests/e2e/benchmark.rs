use std::thread;

use serde_json::{Value, json};

use crate::mock::Mock;
use crate::support::{Client, DataDir, list, text, with};
use crate::{planted, shelf};

struct Subject {
    start: fn(Option<&'static str>) -> Mock,
    auth: Value,
    variables: Value,
    workflow: Option<&'static str>,
    varied: &'static [&'static str],
}

fn failures(subject: &Subject, bug: Option<&'static str>) -> Vec<String> {
    let (root, mock) = (DataDir::new(), (subject.start)(bug));
    let c = Client::start(&root);
    let api = c.register("subject", &mock.url);
    c.ok("discover_api", json!({"api_id": api}));
    c.ok(
        "configure_auth",
        with(json!({ "api_id": api }), subject.auth.clone()),
    );
    c.ok(
        "set_request_variables",
        json!({"api_id": api, "variables": subject.variables}),
    );
    let mut endpoints: Vec<_> = c.endpoints(&api).into_keys().collect();
    endpoints.sort();
    let kinds = ["happy_path", "edge_case", "security"];
    let mut made = vec![
        c.ok(
            "generate_test_cases",
            json!({"api_id": api, "endpoints": endpoints, "test_types": kinds}),
        ),
        c.ok("generate_behavior_tests", json!({ "api_id": api })),
    ];
    if let Some(workflow) = subject.workflow {
        made.push(c.ok(
            "generate_workflow_tests",
            json!({"api_id": api, "workflow_description": workflow}),
        ));
    }
    let batches: Vec<_> = made.iter().map(|made| made["batch_id"].clone()).collect();
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "all", "test_cases": batches}),
    );
    let run = c.ok(
        "run_test_suite",
        json!({"suite_id": suite["suite_id"], "wait_seconds": 60}),
    );
    let failed = list(&run["test_cases"])
        .iter()
        .filter(|case| case["status"] == "failed");
    let mut failed: Vec<_> = failed.map(|case| text(&case["name"]).to_string()).collect();
    for (endpoint, id) in c.endpoints(&api) {
        if !subject.varied.contains(&&*endpoint) {
            continue;
        }
        let found = c.ok(
            "fuzz_endpoint",
            json!({"endpoint_id": id, "requests": 200, "seed": 7}),
        );
        let findings = list(&found["findings"]).iter();
        failed.extend(findings.map(|f| format!("fuzz {endpoint}: {}", text(&f["summary"]))));
    }
    failed.sort();
    failed
}

fn score(subject: &Subject, bugs: &[&'static str]) {
    let clean = failures(subject, None);
    println!("false failures: {clean:#?}");
    let found: Vec<_> = thread::scope(|scope| {
        let start = |bug: &&'static str| {
            let bug = *bug;
            scope.spawn(move || (bug, failures(subject, Some(bug))))
        };
        let runs: Vec<_> = bugs.iter().map(start).collect();
        runs.into_iter().map(|run| run.join().unwrap()).collect()
    });
    let mut missed = Vec::new();
    for (bug, failed) in &found {
        let new: Vec<_> = failed.iter().filter(|name| !clean.contains(name)).collect();
        if new.is_empty() {
            missed.push(bug);
        }
        println!("{bug}: {new:?}");
    }
    println!("missed: {missed:?}");
    assert!(clean.is_empty(), "false failures: {clean:#?}");
    assert!(missed.is_empty(), "missed {missed:?}");
}

#[test]
fn planted_bugs() {
    let subject = Subject {
        start: planted::planted,
        auth: json!({"auth_type": "bearer", "credentials": {"token": planted::OWNER_TOKEN}}),
        variables: json!({"email": planted::OWNER.0, "password": planted::OWNER.1, "id": "1"}),
        workflow: Some(
            "log in, then create a project, then get the project, then update the project, then \
             get the project, then delete the project, then get the project",
        ),
        varied: &[
            "POST /projects",
            "PATCH /projects/{id}",
            "POST /auth/signup",
            "GET /projects/{id}",
        ],
    };
    score(&subject, &planted::BUGS);
}

#[test]
fn planted_bugs_with_cookies() {
    let key = json!({"key": shelf::SESSION, "name": "sid", "in": "cookie"});
    let subject = Subject {
        start: shelf::shelf,
        auth: json!({"auth_type": "api_key", "credentials": key}),
        variables: json!({"username": "seeded", "password": "seeded-pass-1"}),
        workflow: None,
        varied: &[
            "GET /shelves",
            "POST /shelves",
            "PUT /shelves/{shelfId}",
            "POST /shelves/{shelfId}/books",
            "GET /shelves/{shelfId}/books/{bookId}",
            "PUT /account",
        ],
    };
    score(&subject, &shelf::BUGS);
}
