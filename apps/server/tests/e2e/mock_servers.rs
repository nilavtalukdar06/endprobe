use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::listener::Listener;
use crate::support::{Client, DataDir, NOWHERE, assert_not_stored, each, list, random_id, text};

fn shop() -> Value {
    let body = |schema: &str| {
        json!({"content": {"application/json": {
            "schema": {"$ref": format!("#/components/schemas/{schema}")}}}})
    };
    let described = |schema: &str| {
        let mut response = body(schema);
        response["description"] = json!("ok");
        response
    };
    let id = json!({"name": "item_id", "in": "path", "required": true,
                    "schema": {"type": "integer"}});
    json!({
        "openapi": "3.0.3",
        "info": {"title": "Shop", "version": "1"},
        "servers": [{"url": "https://shop.test/v1"}],
        "paths": {
            "/items": {
                "get": {
                    "parameters": [
                        {"name": "limit", "in": "query", "schema": {"type": "integer", "maximum": 50}},
                        {"name": "tags", "in": "query",
                         "schema": {"type": "array", "items": {"type": "integer"}}}],
                    "responses": {"200": described("Page")}
                },
                "post": {
                    "requestBody": {"required": true, "content": body("Item")["content"]},
                    "responses": {"201": described("Item"), "422": described("Problem")}
                },
            },
            "/items/{item_id}": {
                "parameters": [id],
                "get": {"responses": {"200": described("Item"), "404": described("Problem")}},
                "patch": {"requestBody": body("Patch"), "responses": {"200": described("Item")}},
                "delete": {"responses": {"204": {"description": "gone"}}},
            },
            "/users/{user_id}/orders": {
                "parameters": [{"name": "user_id", "in": "path", "required": true,
                                "schema": {"type": "string"}}],
                "get": {"responses": {"200": {"description": "ok", "content": {"application/json":
                    {"schema": {"type": "array", "items": {"$ref": "#/components/schemas/Order"}}}}}}},
                "post": {"requestBody": body("Order"), "responses": {"201": described("Order")}},
            },
            "/users/{user_id}/orders/{id}": {
                "parameters": [{"name": "user_id", "in": "path", "required": true,
                                "schema": {"type": "string"}},
                               {"name": "id", "in": "path", "required": true,
                                "schema": {"type": "string", "format": "uuid"}}],
                "get": {"responses": {"200": described("Order")}},
            },
            "/me": {"get": {"security": [{"token": []}],
                "responses": {"200": {"description": "ok", "content": {"application/json": {
                    "schema": {"type": "object"}, "example": {"name": "Ann"}}}}}}},
            "/ping": {"post": {"responses": {"405": described("Problem")}}},
            "/login": {"post": {
                "requestBody": {"required": true, "content": {"application/x-www-form-urlencoded": {
                    "schema": {"type": "object", "required": ["user", "age"], "properties": {
                        "user": {"type": "string"}, "age": {"type": "integer"}}}}}},
                "responses": {"200": {"description": "ok", "content": {"text/plain":
                    {"schema": {"type": "string", "example": "welcome"}}}}}}},
        },
        "components": {
            "securitySchemes": {"token": {"type": "http", "scheme": "bearer"}},
            "schemas": {
                "Item": {"type": "object", "required": ["id", "name", "secret"], "properties": {
                    "id": {"type": "integer", "readOnly": true},
                    "name": {"type": "string", "example": "Lamp"},
                    "price": {"type": "number", "minimum": 0},
                    "secret": {"type": "string", "writeOnly": true},
                    "parent": {"$ref": "#/components/schemas/Item"},
                    "created_at": {"type": "string", "format": "date-time", "readOnly": true}}},
                "Patch": {"type": "object", "properties": {
                    "name": {"type": "string"}, "price": {"type": "number"}}},
                "Page": {"type": "object", "required": ["items", "total"], "properties": {
                    "items": {"type": "array", "items": {"$ref": "#/components/schemas/Item"}},
                    "total": {"type": "integer"}}},
                "Order": {"type": "object", "required": ["id"], "properties": {
                    "id": {"type": "string", "format": "uuid", "readOnly": true},
                    "user_id": {"type": "string"}, "note": {"type": "string"}}},
                "Problem": {"type": "object", "properties": {
                    "detail": {"type": "string", "example": "nothing here"}}},
            },
        },
    })
}

fn register(c: &Client) -> Value {
    let api = c.register("My Shop", NOWHERE);
    c.ok(
        "discover_api",
        json!({"api_id": api, "spec_document": shop().to_string()}),
    );
    api
}

#[test]
fn mocks_answer_like_the_api() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = register(&c);
    let mock = c.ok("create_mock_server", json!({"api_id": api}));
    assert_eq!(mock["name"], "my-shop");
    assert_eq!(mock["serving"]["running"], false);
    assert!(text(&mock["serving"]["start_command"]).ends_with("serve"));

    let http = Listener::start(&root);
    assert_eq!(http.get("/health").json()["status"], "ok");
    let mock = c.ok("list_mock_servers", json!({"api_id": api}))[0].take();
    assert_eq!(mock["serving"]["running"], true);
    assert_eq!(mock["serving"]["note"], Value::Null);
    assert_eq!(mock["url"], format!("{}/mock/my-shop", http.url()));

    let page = http.get("/mock/my-shop/items?limit=5&tags=1,2");
    assert_eq!(page.status, 200);
    assert_eq!(page.header("content-type"), "application/json");
    let page = page.json();
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["name"], "Lamp");
    assert!(page["items"][0]["created_at"].is_string());
    assert!(page["items"][0].get("secret").is_none());
    let first = page["items"][0]["id"].clone();
    // With the document's base path too
    let same = http.get(&format!("/mock/my-shop/v1/items/{first}")).json();
    assert_eq!(same, page["items"][0]);

    let made = http.json(
        "POST",
        "/mock/my-shop/items",
        json!({"name": "Desk", "price": 9.5, "secret": "s"}),
    );
    assert_eq!(made.status, 201, "{}", made.body);
    let made = made.json();
    assert_eq!(
        (&made["name"], &made["price"]),
        (&json!("Desk"), &json!(9.5))
    );
    assert!(made.get("secret").is_none() && made["id"] != first);
    let place = format!("/mock/my-shop/items/{}", made["id"]);
    assert_eq!(http.get(&place).json(), made);
    assert_eq!(http.get("/mock/my-shop/items").json()["total"], 2);
    let changed = http.json("PATCH", &place, json!({"name": "Table"})).json();
    assert_eq!(
        (&changed["name"], &changed["price"]),
        (&json!("Table"), &json!(9.5))
    );
    assert_eq!(http.get(&place).json(), changed);
    let head = http.send("HEAD", &place, &[], "");
    assert_eq!((head.status, head.body.as_str()), (200, ""));
    let gone = http.send("DELETE", &place, &[], "");
    assert_eq!((gone.status, gone.body.as_str()), (204, ""));
    let missing = http.get(&place);
    assert_eq!(
        (missing.status, missing.json()),
        (404, json!({"detail": "nothing here"}))
    );

    // Nested collections are separate
    let ann = http.json(
        "POST",
        "/mock/my-shop/users/ann/orders",
        json!({"note": "x"}),
    );
    let order = text(&ann.json()["id"]).to_string();
    let orders = |user: &str| {
        http.get(&format!("/mock/my-shop/users/{user}/orders"))
            .json()
    };
    assert_eq!(list(&orders("ann")).len(), 2);
    assert_eq!(orders("bob")[0]["user_id"], "bob");
    assert_eq!(list(&orders("bob")).len(), 1);
    assert_eq!(
        http.get(&format!("/mock/my-shop/users/ann/orders/{order}"))
            .status,
        200
    );
    assert_eq!(
        http.get(&format!("/mock/my-shop/users/bob/orders/{order}"))
            .status,
        404
    );

    c.ok("reset_mock_server", json!({"mock_id": mock["mock_id"]}));
    assert_eq!(http.get("/mock/my-shop/items").json()["total"], 1);

    c.ok(
        "create_mock_server",
        json!({"api_id": api, "stateful": false}),
    );
    let plain = http.json(
        "POST",
        "/mock/my-shop/items",
        json!({"name": "a", "secret": "b"}),
    );
    assert_eq!((plain.status, &plain.json()["name"]), (201, &json!("Lamp")));
    assert_eq!(http.get("/mock/my-shop/items/99").status, 200);
}

#[test]
fn mocks_refuse_wrong_requests() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = register(&c);
    let mock = c.ok("create_mock_server", json!({"api_id": api, "name": "shop"}));
    let http = Listener::start(&root);

    for (path, place) in [
        ("/items?limit=x", "query.limit"),
        ("/items?limit=51", "query.limit"),
        ("/items?tags=1,b", "query.tags[1]"),
        ("/items/abc", "path.item_id"),
    ] {
        let refused = http.get(&format!("/mock/shop{path}"));
        assert_eq!(refused.status, 400, "{path}");
        assert_eq!(refused.json()["problems"][0]["location"], place);
    }
    let post = |body: Value| http.json("POST", "/mock/shop/items", body);
    let refused = post(json!({"name": 5, "price": -1}));
    assert_eq!(refused.status, 422);
    assert_eq!(
        each(&refused.json()["problems"], "location"),
        ["body.name", "body.price", "body"]
    );
    assert_eq!(http.send("POST", "/mock/shop/items", &[], "").status, 422);
    let json_type = [("Content-Type", "application/json")];
    let broken = http.send("POST", "/mock/shop/items", &json_type, "{");
    assert_eq!(broken.json()["problems"][0]["rule"], "json");
    let xml = http.send(
        "POST",
        "/mock/shop/items",
        &[("Content-Type", "text/xml")],
        "<a/>",
    );
    assert_eq!(xml.json()["problems"][0]["rule"], "content-type");

    let form = [("Content-Type", "application/x-www-form-urlencoded")];
    let login = |body: &str| http.send("POST", "/mock/shop/login", &form, body);
    let welcome = login("user=5&age=7");
    assert_eq!((welcome.status, welcome.body.as_str()), (200, "welcome"));
    assert_eq!(welcome.header("content-type"), "text/plain");
    assert_eq!(
        login("user=a&age=x").json()["problems"][0]["location"],
        "body.age"
    );

    // Only errors are documented, but the request is fine
    assert_eq!(http.send("POST", "/mock/shop/ping", &[], "").status, 200);

    assert_eq!(http.get("/mock/shop/nope").status, 404);
    assert_eq!(http.get("/mock/other/items").status, 404);
    assert_eq!(http.get("/what").status, 404);
    let wrong = http.send("PUT", "/mock/shop/items", &[], "");
    assert_eq!((wrong.status, wrong.header("allow")), (405, "GET, POST"));

    let refused = http.get("/mock/shop/me");
    assert_eq!(refused.status, 401);
    let token = [("Authorization", "Bearer very-secret-token")];
    let me = http.send("GET", "/mock/shop/me", &token, "");
    assert_eq!(me.json(), json!({"name": "Ann"}));

    let received = c.ok(
        "list_received_requests",
        json!({"mock_id": mock["mock_id"], "limit": 2}),
    );
    assert_eq!(each(&received, "status_code"), [200, 401]);
    assert!(text(&received[1]["problems"][0]).contains("token"));
    let shown = c.ok(
        "get_received_request",
        json!({"request_id": received[0]["request_id"]}),
    );
    assert_eq!(shown["headers"]["authorization"], "***");
    assert_not_stored(&root.database(), &["very-secret-token"]);

    let lax = json!({"api_id": api, "name": "shop", "validate_requests": false,
                     "require_auth": false});
    c.ok("create_mock_server", lax);
    assert_eq!(http.get("/mock/shop/items?limit=x").status, 200);
    assert_eq!(http.get("/mock/shop/me").status, 200);

    // Too much, and chunked without an end in sight
    let big = "a".repeat(1024 * 1024 + 1);
    assert_eq!(http.send("POST", "/mock/shop/items", &[], &big).status, 413);
}

#[test]
fn responses_can_be_chosen() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = register(&c);
    let mock = c.ok("create_mock_server", json!({"api_id": api, "name": "shop"}));
    let mock = &mock["mock_id"];
    let http = Listener::start(&root);
    let set = |more: Value| {
        let base = json!({"mock_id": mock, "method": "get", "path": "/items"});
        c.ok("set_mock_response", crate::support::with(base, more))
    };

    set(
        json!({"status_code": 503, "body": {"why": "down"}, "times": 2,
               "headers": {"Retry-After": "1"}}),
    );
    for _ in 0..2 {
        let down = http.get("/mock/shop/items?limit=wrong");
        assert_eq!((down.status, down.json()), (503, json!({"why": "down"})));
        assert_eq!(down.header("retry-after"), "1");
    }
    assert_eq!(http.get("/mock/shop/items").status, 200);

    set(json!({"path": "/v1/items/7", "status_code": 404}));
    let shown = set(json!({"path": "/items/{item_id}", "body": "slow", "delay_ms": 300}));
    assert_eq!(
        each(&shown["responses"], "path"),
        ["/items/7", "/items/{item_id}"]
    );
    let documented = http.get("/mock/shop/items/7");
    assert_eq!(
        (documented.status, documented.json()),
        (404, json!({"detail": "nothing here"}))
    );
    let started = Instant::now();
    assert_eq!(http.get("/mock/shop/items/8").body, "slow");
    assert!(started.elapsed() >= Duration::from_millis(300));

    let asked = http.send("POST", "/mock/shop/items", &[("X-Mock-Status", "422")], "");
    assert_eq!(
        (asked.status, asked.json()),
        (422, json!({"detail": "nothing here"}))
    );
    assert_eq!(
        http.send("GET", "/mock/shop/me", &[("X-Mock-Status", "9")], "")
            .status,
        400
    );

    let origin = [("Origin", "http://localhost:3000")];
    let shared = http.send("GET", "/mock/shop/me", &origin, "");
    assert_eq!(
        shared.header("access-control-allow-origin"),
        "http://localhost:3000"
    );
    let ask = [
        origin[0],
        ("Access-Control-Request-Method", "PATCH"),
        ("Access-Control-Request-Headers", "x-a, content-type"),
    ];
    let allowed = http.send("OPTIONS", "/mock/shop/items/8", &ask, "");
    assert_eq!(allowed.status, 204);
    assert_eq!(allowed.header("access-control-allow-methods"), "PATCH");
    assert_eq!(
        allowed.header("access-control-allow-headers"),
        "x-a, content-type"
    );

    let reset = c.ok(
        "reset_mock_server",
        json!({"mock_id": mock, "keep_responses": true}),
    );
    assert_eq!(list(&reset["responses"]).len(), 2);
    let reset = c.ok("reset_mock_server", json!({"mock_id": mock}));
    assert_eq!(reset["responses"], json!([]));
    assert_eq!(
        c.ok("list_received_requests", json!({"mock_id": mock})),
        json!([])
    );

    c.fails(
        "set_mock_response",
        json!({"mock_id": mock, "method": "GET", "path": "/no"}),
        "no GET /no",
    );
    c.fails(
        "set_mock_response",
        json!({"mock_id": mock, "method": "GET", "path": "items"}),
        "start with /",
    );
    c.fails(
        "create_mock_server",
        json!({"api_id": api, "name": "A b"}),
        "lowercase",
    );
    let other = c.register("other", NOWHERE);
    c.fails(
        "create_mock_server",
        json!({"api_id": other}),
        "discover_api",
    );
    c.fails("list_received_requests", json!({}), "Give one of");
    c.fails(
        "delete_mock_server",
        json!({"mock_id": random_id()}),
        "No mock server",
    );
    c.ok("delete_mock_server", json!({"mock_id": mock}));
    assert_eq!(http.get("/mock/shop/items").status, 404);
}

#[test]
fn mocks_handle_many_callers() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = register(&c);
    let mock = c.ok("create_mock_server", json!({"api_id": api, "name": "shop"}));
    let http = Listener::start(&root);
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..30 {
                    let made = http.json(
                        "POST",
                        "/mock/shop/items",
                        json!({"name": "a", "secret": "b"}),
                    );
                    assert_eq!(made.status, 201, "{}", made.body);
                }
            });
        }
    });
    let page = http.get("/mock/shop/items").json();
    assert_eq!(page["total"], 241);
    let mut ids: Vec<_> = each(&page["items"], "id")
        .iter()
        .map(|id| id.as_i64())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 241);
    let kept = c.ok(
        "list_received_requests",
        json!({"mock_id": mock["mock_id"], "limit": 200}),
    );
    assert_eq!(list(&kept).len(), 200);
    assert_eq!(
        crate::support::count(&root.database(), "received_requests"),
        200
    );
}
