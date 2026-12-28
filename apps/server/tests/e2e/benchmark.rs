use std::thread;

use serde_json::{Value, json};

use crate::planted::{BUGS, OWNER, OWNER_TOKEN, planted};
use crate::support::{Client, DataDir, list, text};

fn failures(bug: Option<&'static str>) -> Vec<String> {
    let (root, mock) = (DataDir::new(), planted(bug));
    let c = Client::start(&root);
    let api = c.register("planted", &mock.url);
    c.ok("discover_api", json!({"api_id": api}));
    c.ok(
        "configure_auth",
        json!({"api_id": api, "auth_type": "bearer", "credentials": {"token": OWNER_TOKEN}}),
    );
    c.ok(
        "set_request_variables",
        json!({"api_id": api, "variables": {
        "email": OWNER.0, "password": OWNER.1, "id": "1", "other_user_id": "2"}}),
    );
    let mut batches: Vec<Value> = Vec::new();
    let mut endpoints: Vec<_> = c.endpoints(&api).into_keys().collect();
    endpoints.sort();
    let kinds = ["happy_path", "edge_case", "security"];
    let made = c.ok(
        "generate_test_cases",
        json!({"api_id": api, "endpoints": endpoints, "test_types": kinds}),
    );
    batches.push(made["batch_id"].clone());
    let flow = c.ok("generate_workflow_tests", json!({"api_id": api, "workflow_description":
        "log in, then create a project, then get the project, then update the project, then get the project, then delete the project, then get the project"}));
    batches.push(flow["batch_id"].clone());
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
    failed.sort();
    failed
}

#[test]
fn score() {
    let clean = failures(None);
    println!("false failures: {clean:#?}");
    let found: Vec<_> = thread::scope(|scope| {
        let runs = BUGS.map(|bug| scope.spawn(move || (bug, failures(Some(bug)))));
        runs.map(|run| run.join().unwrap()).into()
    });
    let mut score = 0;
    for (bug, failed) in &found {
        let new: Vec<_> = failed.iter().filter(|name| !clean.contains(name)).collect();
        score += usize::from(!new.is_empty());
        println!("{bug}: {new:?}");
    }
    println!("score: {score} of {}", BUGS.len());
    assert!(clean.is_empty(), "false failures: {clean:#?}");
    assert!(score >= 8, "found only {score} bugs");
}
