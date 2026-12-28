use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::listener::Listener;
use crate::mock::{Mock, Response};
use crate::support::{
    Client, DataDir, NOWHERE, assert_not_stored, check, each, list, random_id, server, text,
};

#[test]
fn webhooks_are_received_and_replayed() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let http = Listener::start(&root);
    let hook = c.ok(
        "create_webhook",
        json!({"name": "payments", "status_code": 202, "response_body": {"got": true}}),
    );
    assert_eq!(hook["url"], format!("{}/hook/payments", http.url()));
    let body = r#"{"type": "paid",  "amount": 5, "card_token": "tok-SECRET-9"}"#;
    let headers = [
        ("Content-Type", "application/json"),
        ("X-Signature", "sha256=abc"),
        ("Authorization", "Bearer hook-SECRET-1"),
    ];
    let reply = http.send("POST", "/hook/payments/eu?attempt=1", &headers, body);
    assert_eq!((reply.status, reply.json()), (202, json!({"got": true})));
    assert_eq!(http.send("POST", "/hook/nope", &[], "").status, 404);

    let id = &hook["webhook_id"];
    let found = c.ok(
        "wait_for_webhook",
        json!({"webhook_id": id, "wait_seconds": 0, "assertions": [
            check("method", "equals", "POST"), check("path", "equals", "/eu"),
            check("query.attempt", "equals", "1"), check("body.type", "equals", "paid"),
            check("body.card_token", "equals", "tok-SECRET-9"),
            check("headers.X-Signature", "contains", "sha256=")]}),
    );
    assert_eq!(found["matched"], true, "{found}");
    let request = &found["request"];
    assert_eq!(
        request["body"],
        json!({"type": "paid", "amount": 5, "card_token": "***"})
    );
    assert_eq!(request["headers"]["authorization"], "***");
    assert_eq!(request["headers"]["x-signature"], "sha256=abc");
    assert_not_stored(&root.database(), &["SECRET", "sha256=abc"]);

    let missed = c.ok(
        "wait_for_webhook",
        json!({"webhook_id": id, "wait_seconds": 0, "assertions": [
            check("body.type", "equals", "refunded"), check("body.card_token", "equals", "x")]}),
    );
    assert_eq!(
        (&missed["matched"], &missed["received"]),
        (&json!(false), &json!(1))
    );
    assert!(
        text(&missed["mismatches"][0]).contains("got \"paid\""),
        "{missed}"
    );
    assert!(!missed.to_string().contains("SECRET"), "{missed}");

    let app = Mock::start(|_| Response::json(500, json!({"error": "bad", "token": "t-1"})));
    let replayed = c.ok(
        "replay_webhook",
        json!({"request_id": request["request_id"], "url": format!("{}/hooks", app.url)}),
    );
    assert_eq!(replayed["status_code"], 500);
    assert_eq!(replayed["body"], json!({"error": "bad", "token": "***"}));
    let got = app.last();
    assert_eq!((got.method.as_str(), got.path.as_str()), ("POST", "/hooks"));
    assert_eq!(got.body, body, "a signature covers the exact bytes");
    assert_eq!(got.header("authorization"), Some("Bearer hook-SECRET-1"));
    assert_eq!(got.query, [("attempt".to_string(), "1".to_string())]);
    let failed = c.ok(
        "replay_webhook",
        json!({"request_id": request["request_id"], "url": NOWHERE}),
    );
    assert!(text(&failed["error"]).contains("ConnectError"));

    c.fails("create_webhook", json!({"name": "a/b"}), "lowercase");
    c.fails(
        "wait_for_webhook",
        json!({"webhook_id": random_id()}),
        "No webhook",
    );
    c.fails(
        "replay_webhook",
        json!({"request_id": random_id(), "url": NOWHERE}),
        "No received",
    );
    let wrong = json!({"webhook_id": id, "wait_seconds": 0,
                       "assertions": [check("status", "equals", 1)]});
    let answer = c.ok("wait_for_webhook", wrong);
    assert!(text(&answer["mismatches"][0]).contains("field must start with"));
    c.ok("delete_webhook", json!({"webhook_id": id}));
    assert_eq!(c.ok("list_webhooks", json!({})), json!([]));
}

#[test]
fn waiting_ends_when_the_webhook_arrives() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let http = Listener::start(&root);
    let hook = c.ok("create_webhook", json!({"name": "jobs"}));
    http.send("POST", "/hook/jobs", &[], "early");
    thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    let found = thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_millis(500));
            http.send("POST", "/hook/jobs", &[], "job=5&done=yes");
            let form = [("Content-Type", "application/x-www-form-urlencoded")];
            http.send("POST", "/hook/jobs", &form, "job=5&done=yes");
        });
        c.ok(
            "wait_for_webhook",
            json!({"webhook_id": hook["webhook_id"], "since_seconds": 0, "wait_seconds": 20,
                   "assertions": [check("body.job", "equals", "5")]}),
        )
    });
    assert_eq!(found["request"]["body"], json!({"job": "5", "done": "yes"}));
    assert_eq!(found["received"], 2);
    assert!(started.elapsed() < Duration::from_secs(10));
    let all = c.ok(
        "list_received_requests",
        json!({"webhook_id": hook["webhook_id"]}),
    );
    assert_eq!(list(&all).len(), 3);
    assert_eq!(each(&all, "status_code"), vec![Value::from(200); 3]);
}

#[test]
fn a_taken_address_is_reported() {
    let root = DataDir::new();
    let http = Listener::start(&root);
    let address = http.url().replace("http://localhost", "127.0.0.1");
    let done = server(&root)
        .arg("serve")
        .env("ENDPROBE_LISTEN", &address)
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(done.status.code(), Some(1));
    let problem = String::from_utf8(done.stderr).unwrap();
    assert!(
        problem.contains(&format!("cannot listen on {address}")),
        "{problem}"
    );
}
