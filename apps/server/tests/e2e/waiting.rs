use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::listener::Listener;
use crate::mock::{Mock, Response};
use crate::support::{Client, DataDir, case, check, get, list, named, status, step, text, with};

fn send_email(port: u16, to: &str, subject: &str, body: &str) -> Vec<String> {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    let mut replies = Vec::new();
    let mut read = || loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let is_last = line.as_bytes().get(3) == Some(&b' ');
        replies.push(line);
        if is_last {
            return;
        }
    };
    read();
    let content =
        format!("From: Shop <shop@a.test>\r\nTo: {to}\r\nSubject: {subject}\r\n\r\n{body}");
    for line in [
        "EHLO test".to_string(),
        "AUTH PLAIN AHVzZXIAcGFzcw==".into(),
        "MAIL FROM:<shop@a.test>".into(),
        format!("RCPT TO:<{to}>"),
        "DATA".into(),
        format!("{content}\r\n..dots\r\n."),
        "QUIT".into(),
    ] {
        writer.write_all(format!("{line}\r\n").as_bytes()).unwrap();
        read();
    }
    replies
}

fn shop(smtp_port: u16) -> Mock {
    let codes: Arc<Mutex<Vec<(String, u32)>>> = Arc::default();
    Mock::start(move |request| {
        let email = request.json()["email"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        match &*request.path {
            "/signup" => {
                let code = 100_000 + 7 * codes.lock().unwrap().len() as u32;
                codes.lock().unwrap().push((email.clone(), code));
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(400));
                    let body = format!("Your code is {code}. Or open https://a.test/v?c={code}.");
                    send_email(smtp_port, &email, "Confirm your account", &body);
                });
                Response::json(201, json!({}))
            }
            _ => {
                let given = request.json()["code"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let codes = codes.lock().unwrap();
                let is_known = codes
                    .iter()
                    .any(|(to, code)| *to == email && code.to_string() == given);
                Response::json(if is_known { 200 } else { 400 }, json!({}))
            }
        }
    })
}

fn post(path: &str, body: Value, expected: u16) -> Value {
    let step = step("POST", path, &[status(expected)]);
    let request = with(step["request"].clone(), json!({ "body": body }));
    with(step, json!({ "request": request }))
}

fn receive(what: Value, assertions: &[Value], extract: Value) -> Value {
    json!({"name": "Receive", "receive": what, "assertions": assertions, "extract": extract,
           "timeout_ms": 5000})
}

fn run(c: &Client, name: &str, cases: &[Value]) -> Value {
    let suite = c.ok(
        "save_test_suite",
        json!({"name": name, "test_cases": cases}),
    );
    let run = c.ok(
        "run_test_suite",
        json!({"suite_id": suite["suite_id"], "wait_seconds": 60}),
    );
    with(run, json!({"suite": suite}))
}

#[test]
fn signing_up_with_an_emailed_code() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let nothing = json!({"email_to": "{{$email}}"});
    let api = c.register("early", "http://127.0.0.1:9");
    let early = run(
        &c,
        "early",
        &[case(&api, "early", &[receive(nothing, &[], json!({}))])],
    );
    assert!(
        early["test_cases"].to_string().contains("start it with"),
        "{early:#}"
    );

    let http = Listener::start(&root);
    let mock = shop(http.smtp_port);
    let api = c.register("shop", &mock.url);
    let to_me = || json!({"email_to": "{{$email}}"});
    let code = json!({"code": "body.text ~ code is (\\d{6})", "link": "body.links[0]"});
    let subject = check("body.subject", "contains", "Confirm");
    let sign_up = || post("/signup", json!({"email": "{{$email}}"}), 201);
    let verify = |code: &str, expected: u16| {
        post(
            "/verify",
            json!({"email": "{{$email}}", "code": code}),
            expected,
        )
    };
    let cases = [
        case(
            &api,
            "verified",
            &[
                sign_up(),
                receive(to_me(), &[subject], code.clone()),
                verify("{{code}}", 200),
                verify("000000", 400),
            ],
        ),
        case(
            &api,
            "second email",
            &[
                sign_up(),
                receive(to_me(), &[], json!({"first": "body.text ~ \\d{6}"})),
                sign_up(),
                receive(
                    to_me(),
                    &[check("body.text", "not_matches", "{{first}}")],
                    code,
                ),
                verify("{{code}}", 200),
            ],
        ),
        case(
            &api,
            "wrong subject",
            &[
                sign_up(),
                with(
                    receive(to_me(), &[check("body.subject", "equals", "Hi")], json!({})),
                    json!({"timeout_ms": 1500}),
                ),
            ],
        ),
        case(
            &api,
            "nobody",
            &[with(
                receive(json!({"email_to": "x@a.test"}), &[], json!({})),
                json!({"timeout_ms": 300}),
            )],
        ),
    ];
    let done = run(&c, "emails", &cases);
    let of = |name: &str| named(&done["test_cases"], name).clone();
    assert_eq!(of("verified")["status"], "passed", "{done:#}");
    assert_eq!(of("second email")["status"], "passed", "{done:#}");
    let wrong = of("wrong subject").to_string();
    assert!(
        wrong.contains("did not match") && wrong.contains("Confirm your account"),
        "{wrong}"
    );
    let nobody = of("nobody").to_string();
    let address = format!("localhost:{}", http.smtp_port);
    assert!(
        nobody.contains("No email to x@a.test") && nobody.contains(&address),
        "{nobody}"
    );

    let sent = mock.log()[0].json();
    let found = c.ok(
        "wait_for_email",
        json!({"to": text(&sent["email"]).to_uppercase(), "wait_seconds": 0,
               "assertions": [check("body.links[0]", "contains", "https://a.test/v?c=")]}),
    );
    assert_eq!(
        (&found["matched"], &found["smtp"]),
        (&json!(true), &json!(address)),
        "{found:#}"
    );
    assert!(
        text(&found["request"]["body"]["text"]).ends_with("\r\n.dots\r\n"),
        "{found:#}"
    );
    let listed = c.ok("list_received_requests", json!({"emails": true}));
    assert_eq!(list(&listed).len(), 4);
    let stored = c.ok(
        "get_received_request",
        json!({"request_id": listed[0]["request_id"]}),
    );
    assert_eq!(stored["body"]["from"], "shop@a.test");

    let exported = c.ok(
        "export_postman_collection",
        json!({"suite_id": done["suite"]["suite_id"]}),
    );
    assert!(
        exported["notes"]
            .to_string()
            .contains("cannot receive emails")
    );
    let waiting = json!({"test_case_id": of("verified")["test_case_id"], "virtual_users": 1,
                         "duration_seconds": 1});
    c.fails("run_load_test", waiting, "waits for something");
}

#[test]
fn smtp_conversation() {
    let root = DataDir::new();
    let _c = Client::start(&root);
    let http = Listener::start(&root);
    let replies = send_email(http.smtp_port, "a@a.test", "S", "Hello");
    let codes: Vec<_> = replies.iter().map(|reply| &reply[..3]).collect();
    let mut expected = vec!["220"];
    expected.extend(["250"; 5]);
    expected.extend(["235", "250", "250", "354", "250", "221"]);
    assert_eq!(codes, expected, "{replies:?}");
}

#[test]
fn work_that_takes_a_while() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let http = Listener::start(&root);
    let hook = c.ok("create_webhook", json!({"name": "paid"}));
    let target = text(&hook["url"]).to_string();
    let started: Mutex<Option<Instant>> = Mutex::default();
    let mock = Mock::start(move |request| match &*request.path {
        "/pay" => {
            started.lock().unwrap().get_or_insert_with(Instant::now);
            let port = target.split(':').nth(2).unwrap().split('/').next().unwrap();
            let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
            let body = json!({"order": request.json()["order"], "n": 5}).to_string();
            write!(
                stream,
                "POST /hook/paid?try=1 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let _ = std::io::read_to_string(&stream);
            Response::json(202, json!({}))
        }
        "/order" => {
            let since = started.lock().unwrap().map(|started| started.elapsed());
            let is_done = since.is_some_and(|since| since > Duration::from_millis(900));
            Response::json(200, json!({"state": if is_done { "paid" } else { "open" }}))
        }
        _ => Response::json(200, json!({"state": "open"})),
    });
    let api = c.register("shop", &mock.url);
    let wait_until_paid = |path: &str, seconds: u32| {
        let step = get(path, &[check("body.state", "equals", "paid")]);
        with(step, json!({ "retry_for_seconds": seconds }))
    };
    let hooked = |order: &str| {
        receive(
            json!({"webhook": "paid"}),
            &[
                check("body.order", "equals", order),
                check("query.try", "equals", "1"),
            ],
            json!({"n": "body.n", "try": "query.try"}),
        )
    };
    let pay = post("/pay", json!({"order": "{{$unique}}"}), 202);
    let cases = [
        case(
            &api,
            "paid",
            &[
                pay,
                hooked("{{$unique}}"),
                get("/same/{{n}}/{{try}}", &[status(200)]),
                wait_until_paid("/order", 10),
            ],
        ),
        case(&api, "never", &[wait_until_paid("/never", 1)]),
    ];
    let done = run(&c, "waits", &cases);
    assert_eq!(
        named(&done["test_cases"], "paid")["status"],
        "passed",
        "{done:#}"
    );
    assert_eq!(named(&done["test_cases"], "never")["status"], "failed");
    assert!(mock.log().iter().any(|request| request.path == "/same/5/1"));
    let tries = mock.log().iter().filter(|r| r.path == "/never").count();
    assert!((3..=6).contains(&tries), "{tries}");

    let both = with(hooked("x"), get("/order", &[]));
    let neither = json!({"name": "empty"});
    let unknown = receive(json!({"webhook": "nope"}), &[], json!({}));
    let on_status = receive(json!({"webhook": "paid"}), &[status(200)], json!({}));
    for (wrong, message) in [
        (both, "not both"),
        (neither, "give it a request, or receive"),
        (on_status, "with receive, field must start"),
    ] {
        let suite = json!({"name": "w", "test_cases": [case(&api, "w", &[wrong])]});
        c.fails("save_test_suite", suite, message);
    }
    let done = run(&c, "unknown", &[case(&api, "unknown", &[unknown])]);
    assert!(
        done["test_cases"]
            .to_string()
            .contains("no webhook named 'nope'")
    );

    let long = case(&api, "long", &[wait_until_paid("/never", 300)]);
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "long", "test_cases": [long]}),
    );
    let run = c.ok(
        "run_test_suite",
        json!({"suite_id": suite["suite_id"], "wait_seconds": 0}),
    );
    let before = Instant::now();
    c.ok(
        "stop_test_execution",
        json!({"execution_id": run["execution_id"]}),
    );
    assert!(before.elapsed() < Duration::from_secs(5));
    drop(http);
}
