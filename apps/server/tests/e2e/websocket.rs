use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::mock::{Mock, Request, Response, Socket};
use crate::support::{
    Client, DataDir, NOWHERE, assert_not_stored, case, check, each, get, list, status, text, with,
};

const TOKEN: &str = "tok-SOCKET-987654";

type Listeners = Arc<Mutex<Vec<Sender<Value>>>>;

fn echo(mut socket: Socket) {
    while let Some(message) = socket.read() {
        match message {
            Message::Text(text) if text.as_str() == "quit" => return socket.close(4000, "bye"),
            Message::Text(text) if text.as_str() == "vanish" => return,
            Message::Text(text) if text.as_str() == "flood" => {
                for _ in 0..40 {
                    socket.send(json!("x".repeat(50_000)));
                }
            }
            Message::Text(text) if text.as_str() == "huge" => {
                socket.send(json!("x".repeat(2_000_000)));
            }
            Message::Text(text) => socket.send(json!(text.as_str())),
            Message::Binary(bytes) => socket.send_bytes(&bytes),
            _ => {}
        }
    }
}

fn events(mut socket: Socket, listeners: &Listeners) {
    let (sender, receiver) = channel();
    socket.send(json!({"type": "welcome", "session": {"id": 7, "token": "session-SECRET-55"}}));
    listeners.lock().unwrap().push(sender);
    if let Ok(event) = receiver.recv_timeout(Duration::from_secs(5)) {
        socket.send(json!({"type": "noise"}));
        socket.send(event);
    }
    while socket.read().is_some() {}
}

fn server() -> Mock {
    let listeners = Listeners::default();
    Mock::keep_alive(move |request: &Request| {
        let signed_in = request.header("authorization") == Some(&format!("Bearer {TOKEN}"));
        let offered = request.header("sec-websocket-protocol").unwrap_or_default();
        match &*request.path {
            "/echo" if offered.contains("chat.v2") => {
                Response::websocket(request, echo).header("Sec-WebSocket-Protocol", "chat.v2")
            }
            "/echo" => Response::websocket(request, echo),
            "/other-protocol" => {
                Response::websocket(request, echo).header("Sec-WebSocket-Protocol", "nope")
            }
            "/wrong-key" => Response::empty(101)
                .header("Upgrade", "websocket")
                .header("Sec-WebSocket-Accept", "bm90IHRoZSBrZXk="),
            "/page" => Response::json(200, json!({"hello": "world"})),
            "/events" if !signed_in => Response::json(401, json!({"error": "log in first"})),
            "/events" => {
                let listeners = listeners.clone();
                Response::websocket(request, move |socket| events(socket, &listeners))
            }
            "/leaky" => {
                let listeners = listeners.clone();
                Response::websocket(request, move |socket| events(socket, &listeners))
            }
            "/late-refusal" => Response::websocket(request, |mut socket| {
                socket.close(4401, "token expired");
            }),
            "/pay" if signed_in => {
                let order = request.json()["order"].clone();
                for listener in listeners.lock().unwrap().drain(..) {
                    let _ = listener.send(json!({"type": "order.paid", "order": {"id": order}}));
                }
                Response::json(202, json!({"accepted": true}))
            }
            _ => Response::json(500, json!({})),
        }
    })
}

fn body(result: &Value) -> &Value {
    assert_eq!(result["error"], Value::Null, "{result}");
    &result["response_body"]
}

#[test]
fn conversations_are_followed() {
    let (root, mock) = (DataDir::new(), server());
    let c = Client::start(&root);
    let echo = mock.url.replace("http://", "ws://") + "/echo";
    let talk = |script: Value| {
        let sent = json!({"url": echo, "script": script});
        c.ok("execute_websocket", sent)
    };

    let result = c.ok(
        "execute_websocket",
        json!({"url": echo, "protocols": ["chat.v1", "chat.v2"], "params": {"room": 5},
               "headers": {"Origin": "https://shop.test"},
               "script": [{"send": {"a": 1, "b": [2]}}, {"send": "plain"}, {"send_base64": "AP8="},
                          {"expect": {"base64": "AP8="}}, {"expect": {"a": 1}}]}),
    );
    assert_eq!(result["status_code"], 101);
    assert_eq!(result["url"], format!("{echo}?room=5"));
    let found = body(&result);
    assert_eq!(found["protocol"], "chat.v2");
    assert_eq!(
        found["replies"],
        json!([{"base64": "AP8="}, {"a": 1, "b": [2]}])
    );
    assert_eq!(
        (&found["closed_by"], &found["close_code"]),
        (&json!("client"), &json!(1000))
    );
    let messages = list(&found["messages"]);
    let from = |who: &str| messages.iter().filter(|m| m["from"] == who).count();
    assert_eq!((from("client"), from("server")), (3, 3), "{found}");
    assert!(messages.iter().all(|message| message["at_ms"].is_u64()));
    let handshake = mock.last();
    assert_eq!(handshake.header("origin"), Some("https://shop.test"));
    assert_eq!(handshake.query, [("room".into(), "5".into())]);
    let details = c.ok(
        "get_execution_details",
        json!({"execution_id": result["execution_id"]}),
    );
    assert_eq!(
        details["request_body"]["script"][1],
        json!({"send": "plain"})
    );

    let ended = talk(json!([{"send": "quit"}, {"expect_close": true}]));
    assert_eq!(
        (&body(&ended)["close_code"], &body(&ended)["close_reason"]),
        (&json!(4000), &json!("bye"))
    );
    assert_eq!(body(&ended)["closed_by"], "server");
    let gone = talk(json!([{"send": "vanish"}, {"expect_close": true}]));
    assert_eq!(body(&gone)["close_code"], 1006);
    assert_eq!(body(&talk(json!([])))["messages"], json!([]));

    let quiet = json!([{"send": "a"}, {"expect_none": "b", "timeout_ms": 100}, {"expect": "a"}]);
    assert_eq!(body(&talk(quiet))["replies"], json!(["a"]));

    for (script, problem) in [
        (
            json!([{"expect": {"type": "x"}, "timeout_ms": 50}]),
            "MessageTimeout: no message matching {\"type\": \"x\"} arrived within 50 ms",
        ),
        (
            json!([{"expect_close": true, "timeout_ms": 50}]),
            "MessageTimeout: the server did not close the connection within 50 ms",
        ),
        (
            json!([{"send": "quit"}, {"expect": {}}]),
            "ConnectionClosed: the server closed the connection (code 4000, bye) before a message \
             matching {} arrived",
        ),
        (
            json!([{"send": "quit"}, {"expect_close": true}, {"send": "more"}]),
            "ConnectionClosed: the server closed the connection (code 4000, bye) before the \
             script had sent everything",
        ),
        (
            json!([{"send": "a"}, {"expect_none": "a"}]),
            "UnexpectedMessage: a message matching \"a\" arrived, but none should",
        ),
        (
            json!([{"send": "a"}, {"expect": "b", "unless": "a"}]),
            "UnexpectedMessage: a message matching \"a\" arrived before one matching \"b\"",
        ),
        (
            json!([{"send": "huge"}, {"expect": "b"}]),
            "MessageTooLarge: a message is larger than 1048576 bytes",
        ),
    ] {
        let failed = talk(script);
        assert_eq!(
            (&failed["error"], &failed["status_code"]),
            (&json!(problem), &json!(101))
        );
        assert!(failed["response_body"]["messages"].is_array(), "{failed}");
    }

    let flooded = talk(json!([{"send": "flood"}, {"send": "done"}, {"expect": "done"}]));
    assert_eq!(
        (&flooded["body_truncated"], &flooded["error"]),
        (&json!(true), &Value::Null)
    );

    let slow = c.ok(
        "execute_websocket",
        json!({"url": echo, "script": [{"expect": {}}], "timeout_ms": 200}),
    );
    let error = "MessageTimeout: no message matching {} arrived before the timeout of 200 ms for \
                 the whole conversation";
    assert_eq!(slow["error"], error);
}

#[test]
fn connections_that_are_not_opened() {
    let (root, mock) = (DataDir::new(), server());
    let c = Client::start(&root);
    let open = |path: &str| {
        let url = format!("{}{path}", mock.url);
        c.ok(
            "execute_websocket",
            json!({"url": url, "script": [{"send": "a"}]}),
        )
    };
    let refused = open("/events");
    assert_eq!(refused["status_code"], 401);
    assert_eq!(body(&refused), &json!({"error": "log in first"}));
    for (path, status, problem) in [
        (
            "/page",
            200,
            "HandshakeError: the server answered HTTP 200 instead of opening",
        ),
        (
            "/wrong-key",
            101,
            "HandshakeError: the server's Sec-WebSocket-Accept header",
        ),
        (
            "/other-protocol",
            101,
            "HandshakeError: the server chose the subprotocol nope",
        ),
    ] {
        let failed = open(path);
        assert_eq!(failed["status_code"], status);
        assert!(text(&failed["error"]).starts_with(problem), "{failed}");
    }
    let nowhere = c.ok(
        "execute_websocket",
        json!({"url": NOWHERE.replace("http", "ws")}),
    );
    assert!(
        text(&nowhere["error"]).starts_with("ConnectError"),
        "{nowhere}"
    );

    let api = c.register("shop", &mock.url);
    for (tool, arguments, problem) in [
        ("execute_websocket", json!({"url": "/echo"}), "absolute"),
        (
            "execute_websocket",
            json!({"url": "ws://other.test/x", "api_id": api}),
            "must be on",
        ),
        (
            "execute_websocket",
            json!({"url": "/echo", "api_id": api, "script": [{}]}),
            "exactly one",
        ),
        (
            "execute_websocket",
            json!({"url": "/echo", "api_id": api, "headers": {"Upgrade": "x"}}),
            "set by Endprobe",
        ),
        (
            "execute_websocket",
            json!({"url": "/echo", "api_id": api, "script": [{"send_base64": "%%"}]}),
            "not valid base64",
        ),
        (
            "execute_websocket",
            json!({"url": "/echo", "api_id": api, "script": [{"send": "{{nope}}"}]}),
            "Unknown variable {{nope}}",
        ),
        (
            "execute_request",
            json!({"method": "GET", "url": "ws://a.test"}),
            "execute_websocket",
        ),
    ] {
        c.fails(tool, arguments, problem);
    }
}

fn socket(url: &str, script: Value, assertions: &[Value]) -> Value {
    let mut step = get(url, assertions);
    step["name"] = json!(format!("talk to {url}"));
    step["request"]["websocket"] = json!({"script": script});
    step
}

#[test]
fn websocket_steps_in_a_suite() {
    let (root, mock) = (DataDir::new(), server());
    let c = Client::start(&root);
    let api = c.register("shop", &mock.url);
    c.ok(
        "configure_auth",
        json!({"api_id": api, "auth_type": "bearer", "credentials": {"token": TOKEN}}),
    );
    c.ok(
        "set_request_variables",
        json!({"api_id": api, "variables": {"order": "81"}, "secret": false}),
    );
    let pay = json!({"request": {"method": "POST", "url": "/pay",
                                 "body": {"order": "{{order|json}}"}}});
    let paid = json!({"expect": {"type": "order.paid"}, "timeout_ms": 5000});
    let signed_out = |step: Value| {
        let mut step = step;
        step["request"]["use_auth"] = json!(false);
        step
    };
    let security = |case: Value| with(case, json!({"test_type": "security"}));
    let workflow = [
        with(
            socket(
                "/events",
                json!([{"expect": {"type": "welcome"}}, pay, paid]),
                &[
                    status(101),
                    check("body.replies[1].order.id", "equals", 81),
                    check("body.close_code", "equals", 1000),
                ],
            ),
            json!({"extract": {"session_id": "body.replies[0].session.id"}}),
        ),
        socket(
            "/echo",
            json!([{"send": "id {{session_id}}"}, {"expect": "id 7"}]),
            &[],
        ),
    ];
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "live", "test_cases": [
            case(&api, "payment is announced", &workflow),
            security(case(&api, "refused without a token",
                &[signed_out(socket("/events", json!([]), &[status(401)]))])),
            security(case(&api, "expired token",
                &[socket("/late-refusal", json!([{"expect_close": true}]),
                         &[check("body.close_code", "equals", 4401)])])),
            security(case(&api, "others hear nothing", &[signed_out(socket("/leaky",
                json!([{"expect_none": {"type": "welcome"}, "timeout_ms": 500}]), &[]))])),
            case(&api, "nothing comes", &[socket("/echo",
                json!([{"expect": {"type": "x"}, "timeout_ms": 50}]), &[])]),
            case(&api, "closed early", &[socket("/late-refusal", json!([{"expect": {}}]), &[])]),
            case(&api, "not a socket", &[socket("/page", json!([]), &[])]),
            case(&api, "refused unnoticed", &[signed_out(socket("/events", json!([]),
                &[check("duration_ms", "less_than", 60000)]))]),
        ]}),
    );
    let ids = json!({"suite_id": suite["suite_id"]});
    let run = c.ok(
        "run_test_suite",
        with(ids.clone(), json!({"wait_seconds": 60})),
    );
    assert_eq!(
        (&run["passed"], &run["failed"]),
        (&json!(3), &json!(5)),
        "{run}"
    );
    let analysis = c.ok(
        "analyze_failure",
        json!({"execution_id": run["execution_id"]}),
    );
    let mut causes: Vec<_> = list(&analysis["categories"])
        .iter()
        .flat_map(|category| {
            let cases = list(&category["cases"]).iter();
            cases.map(|case| (text(&case["name"]), text(&category["category"])))
        })
        .collect();
    causes.sort();
    assert_eq!(
        causes,
        [
            ("closed early", "connection_closed"),
            ("not a socket", "not_a_websocket"),
            ("nothing comes", "missing_message"),
            ("others hear nothing", "security_gap"),
            ("refused unnoticed", "authentication"),
        ]
    );
    assert_not_stored(&root.database(), &[TOKEN, "session-SECRET-55"]);

    let first = &list(&suite["test_cases"])[0]["test_case_id"];
    let saved = c.ok("get_test_case", json!({"test_case_id": first}));
    assert_eq!(saved["requires_variables"], json!(["order"]));
    let script = &saved["steps"][0]["request"]["websocket"]["script"];
    assert_eq!(script[0], json!({"expect": {"type": "welcome"}}));

    let baseline = with(ids.clone(), json!({"execution_id": run["execution_id"]}));
    c.ok("create_baseline", baseline);

    let load = c.ok(
        "run_load_test",
        json!({"test_case_id": first, "virtual_users": 3, "duration_seconds": 1.5,
               "thresholds": {"max_error_rate": 0}}),
    );
    assert_eq!(load["passed"], true, "{load}");
    let talked = &load["summary"]["steps"][0];
    let (count, timing) = (&talked["requests"], &talked["websocket"]);
    assert_eq!(timing["replies"], count.as_u64().unwrap() * 2);
    let median = |name: &str| timing[name]["p50"].as_f64().unwrap();
    assert!(median("connect_ms") <= talked["latency_ms"]["p50"].as_f64().unwrap());
    assert!(timing["reply_ms"]["max"].as_f64().unwrap() > 0.0);

    let spec = json!({"openapi": "3.0.3", "info": {"title": "Shop", "version": "1"},
        "paths": {"/page": {"get": {"responses": {"200": {"description": "ok"}}}}}});
    std::fs::write(root.join("openapi.json"), spec.to_string()).unwrap();
    c.ok(
        "discover_api",
        json!({"api_id": api, "spec_path": root.join("openapi.json")}),
    );
    let coverage = c.ok("get_test_coverage", json!({"api_id": api}));
    assert!(list(&coverage["not_in_spec"]).contains(&json!("WEBSOCKET /echo")));

    c.fails("export_postman_collection", ids.clone(), "can hold");
    let more = json!({"test_cases": [case(&api, "page", &[get("/page", &[status(200)])])]});
    c.ok("add_test_cases", with(ids.clone(), more));
    let exported = c.ok("export_postman_collection", ids);
    assert_eq!(exported["request_count"], 1);
    let notes = exported["notes"].to_string();
    assert!(notes.contains("Left out the WebSocket step"), "{notes}");

    for (websocket, method, problem) in [
        (
            json!({"script": [{"send": "a", "expect": {}}]}),
            "GET",
            "exactly one",
        ),
        (json!({}), "POST", "method GET"),
        (json!({"scripts": []}), "GET", "scripts"),
    ] {
        let mut step = socket("/echo", json!([]), &[]);
        step["request"]["websocket"] = websocket;
        step["request"]["method"] = json!(method);
        let bad = json!({"name": "bad", "test_cases": [case(&api, "bad", &[step])]});
        c.fails("save_test_suite", bad, problem);
    }
}

const FIELDS: &str = "{ orderPaid(shop: $shop) { id } }";

fn graphql(request: &Request) -> Response {
    static LISTENERS: Mutex<Vec<Sender<Value>>> = Mutex::new(Vec::new());
    if request.path == "/pay" {
        for listener in LISTENERS.lock().unwrap().drain(..) {
            for number in 1..=2 {
                let _ = listener.send(json!({"data": {"orderPaid": {"id": number}}}));
            }
        }
        return Response::json(200, json!({}));
    }
    let talk = |mut socket: Socket| {
        let hello = socket.read_json().unwrap();
        if hello["payload"]["token"] != TOKEN {
            return socket.close(4403, "Forbidden");
        }
        socket.send(json!({"type": "connection_ack"}));
        let asked = socket.read_json().unwrap();
        assert_eq!(asked["type"], "subscribe");
        if asked["payload"]["variables"]["shop"].is_null() {
            socket.send(json!({"id": asked["id"], "type": "error",
                               "payload": [{"message": "shop is required"}]}));
        } else {
            socket.send(json!({"type": "ping"}));
            assert_eq!(socket.read_json().unwrap()["type"], "pong");
            let (sender, receiver) = channel();
            LISTENERS.lock().unwrap().push(sender);
            while let Ok(event) = receiver.recv_timeout(Duration::from_secs(2)) {
                socket.send(json!({"id": asked["id"], "type": "next", "payload": event}));
            }
        }
        while socket.read().is_some() {}
        thread::yield_now();
    };
    let protocol = request.header("sec-websocket-protocol");
    assert_eq!(protocol, Some("graphql-transport-ws"));
    Response::websocket(request, talk).header("Sec-WebSocket-Protocol", "graphql-transport-ws")
}

#[test]
fn graphql_subscriptions() {
    let (root, mock) = (DataDir::new(), Mock::start(graphql));
    let c = Client::start(&root);
    let api = c.register("shop", &mock.url);
    c.ok(
        "set_request_variables",
        json!({"api_id": api, "variables": {"token": TOKEN}}),
    );
    let ask = |more: Value| {
        let base = json!({"api_id": api, "variables": {"shop": 5},
                          "query": format!("subscription Paid($shop: ID!) {FIELDS}"),
                          "connection_params": {"token": "{{token}}"}});
        c.ok("execute_graphql_subscription", with(base, more))
    };
    let trigger = json!({"method": "POST", "url": "/pay"});
    let result = ask(json!({"events": 2, "trigger": trigger}));
    assert_eq!(result["succeeded"], true, "{result}");
    assert_eq!(
        result["events"],
        json!([{"data": {"orderPaid": {"id": 1}}}, {"data": {"orderPaid": {"id": 2}}}])
    );
    assert!(!result.to_string().contains(TOKEN));

    let step = json!({"name": "paid", "request": result["test_request"], "assertions": [
        check("body.replies[1].payload.data.orderPaid.id", "equals", 1)]});
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "live", "test_cases": [case(&api, "paid", &[step])]}),
    );
    let run = c.ok(
        "run_test_suite",
        json!({"suite_id": suite["suite_id"], "wait_seconds": 60}),
    );
    assert_eq!(run["passed"], 1, "{run}");

    let wrong = ask(json!({"variables": {}}));
    assert_eq!(wrong["succeeded"], false);
    assert_eq!(wrong["graphql_errors"], json!(["shop is required"]));
    let refused = ask(json!({"connection_params": {}}));
    assert_eq!(refused["succeeded"], false);
    assert!(
        text(&refused["error"]).contains("code 4403, Forbidden"),
        "{refused}"
    );
    let quiet = ask(json!({"timeout_ms": 300}));
    assert!(
        text(&quiet["error"]).starts_with("MessageTimeout"),
        "{quiet}"
    );
}

#[test]
fn graphql_subscription_tests_are_generated() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("shop", NOWHERE);
    let id = json!({"kind": "NON_NULL", "ofType": {"kind": "SCALAR", "name": "ID"}});
    let order = json!({"kind": "OBJECT", "name": "Order"});
    let field = |name: &str, arguments: Value, kind: &Value| json!({"name": name, "args": arguments, "type": kind});
    let schema = json!({"__schema": {
    "queryType": {"name": "Query"}, "subscriptionType": {"name": "Subscription"},
    "types": [
        {"kind": "OBJECT", "name": "Query", "fields": [field("order", json!([]), &order)]},
        {"kind": "OBJECT", "name": "Subscription", "fields": [
            field("orderPaid", json!([{"name": "shop", "type": id}]), &order)]},
        {"kind": "OBJECT", "name": "Order", "fields": [field("id", json!([]), &id)]}
    ]}});
    std::fs::write(root.join("schema.json"), schema.to_string()).unwrap();
    let found = c.ok(
        "discover_graphql_schema",
        json!({"api_id": api, "introspection_path": root.join("schema.json")}),
    );
    assert_eq!(
        (&found["subscription_count"], &found["notes"]),
        (&json!(1), &json!([]))
    );
    let listed = c.ok("list_graphql_operations", json!({"api_id": api}));
    assert_eq!(
        each(&listed["operations"], "kind"),
        ["query", "subscription"]
    );

    let all = c.drafts("generate_graphql_tests", json!({"api_id": api}));
    assert!(
        all["notes"]
            .to_string()
            .contains("Left out 1 subscriptions"),
        "{all}"
    );
    let made = c.drafts(
        "generate_graphql_tests",
        json!({"api_id": api, "operations": ["orderPaid"]}),
    );
    assert_eq!(
        each(&made["test_cases"], "name"),
        [
            "subscription orderPaid: is accepted",
            "subscription orderPaid: missing argument shop"
        ]
    );
    let request = &made["test_cases"][0]["steps"][0]["request"];
    let subscribe = &request["websocket"]["script"][2]["send"];
    assert_eq!(
        subscribe["payload"]["query"],
        "subscription Test_orderPaid($shop: ID!) { orderPaid(shop: $shop) { id } }"
    );
    assert_eq!(made["test_cases"][0]["requires_variables"], json!(["shop"]));
}
