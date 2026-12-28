use std::fs;

use serde_json::{Value, json};

use crate::mock::{Mock, Request, Response};
use crate::support::{Client, DataDir, NOWHERE, count, each, list, text};

const TOKEN: &str = "tok-GRAPHQL-123456";

fn named(kind: &str, name: &str) -> Value {
    json!({"kind": kind, "name": name, "ofType": null})
}

fn required(inner: Value) -> Value {
    json!({"kind": "NON_NULL", "name": null, "ofType": inner})
}

fn list_of(inner: Value) -> Value {
    json!({"kind": "LIST", "name": null, "ofType": inner})
}

fn argument(name: &str, kind: Value) -> Value {
    json!({"name": name, "description": null, "type": kind, "defaultValue": null})
}

fn field(name: &str, arguments: Value, kind: Value) -> Value {
    json!({"name": name, "description": format!("The {name}"), "args": arguments, "type": kind,
           "isDeprecated": false})
}

fn schema() -> Value {
    let scalar = |name: &str| named("SCALAR", name);
    let user = || named("OBJECT", "User");
    let object =
        |name: &str, fields: Value| json!({"kind": "OBJECT", "name": name, "fields": fields});
    json!({
        "queryType": {"name": "Query"}, "mutationType": {"name": "Mutation"},
        "subscriptionType": null,
        "types": [
            object("Query", json!([
                field("user", json!([argument("id", required(scalar("ID")))]), user()),
                field("users", json!([argument("first", scalar("Int")), argument("role", named("ENUM", "Role"))]),
                      required(named("OBJECT", "UserConnection")))
            ])),
            object("Mutation", json!([
                field("createUser", json!([argument("input", required(named("INPUT_OBJECT", "NewUser")))]),
                      required(user()))
            ])),
            object("User", json!([
                field("id", json!([]), required(scalar("ID"))),
                field("name", json!([]), scalar("String")),
                field("friends", json!([]), list_of(user())),
                field("avatar", json!([argument("size", required(scalar("Int")))]), scalar("String"))
            ])),
            object("UserConnection", json!([field("edges", json!([]), list_of(named("OBJECT", "UserEdge")))])),
            object("UserEdge", json!([field("node", json!([]), user())])),
            {"kind": "ENUM", "name": "Role", "enumValues": [{"name": "ADMIN"}]},
            {"kind": "INPUT_OBJECT", "name": "NewUser", "inputFields": [
                argument("name", required(scalar("String"))),
                argument("roles", required(list_of(required(named("ENUM", "Role"))))),
                argument("born", scalar("Date"))
            ]}
        ]
    })
}

fn answer(request: &Request) -> Response {
    let body = request.json();
    let error = |message: &str| Response::json(200, json!({"errors": [{"message": message}]}));
    if request.header("authorization") != Some(&format!("Bearer {TOKEN}")) {
        return Response::json(401, json!({"errors": [{"message": "Log in first"}]}));
    }
    let query = body["query"].as_str().unwrap_or_default();
    let variables = &body["variables"];
    let user = json!({"id": "7", "name": "Ann"});
    if query.contains("__schema") {
        return Response::json(200, json!({"data": {"__schema": schema()}}));
    }
    if query.contains(" user(") {
        return match variables["id"].as_str() {
            Some("7") => Response::json(200, json!({"data": {"user": user}})),
            _ => error(&format!("No such user, token {TOKEN}")),
        };
    }
    if query.contains(" user ") {
        return error("Argument id is required");
    }
    if query.contains(" users") {
        let is_wrong = |value: &Value| value.is_string();
        if is_wrong(&variables["first"]) || is_wrong(&variables["role"]) {
            return error("Wrong type");
        }
        let edges = json!([{"node": user}]);
        return Response::json(200, json!({"data": {"users": {"edges": edges}}}));
    }
    if variables["input"]["name"].is_string() && variables["input"]["roles"] == json!(["ADMIN"]) {
        return Response::json(200, json!({"data": {"createUser": user}}));
    }
    error("input is required")
}

#[test]
fn schemas_queries_and_tests() {
    let (root, mock) = (DataDir::new(), Mock::start(answer));
    let c = Client::start(&root);
    let api = c.register("shop", &mock.url);
    let this = json!({"api_id": api});
    c.fails(
        "list_graphql_operations",
        this.clone(),
        "discover_graphql_schema",
    );
    c.fails("discover_graphql_schema", this.clone(), "Log in first");
    c.ok(
        "configure_auth",
        json!({"api_id": api, "auth_type": "bearer", "credentials": {"token": TOKEN}}),
    );
    let found = c.ok("discover_graphql_schema", this.clone());
    assert_eq!(
        found,
        json!({"api_id": api, "path": "/graphql", "query_count": 2, "mutation_count": 1,
               "subscription_count": 0, "type_count": 7, "changed": true, "notes": []})
    );
    assert_eq!(
        c.ok("discover_graphql_schema", this.clone())["changed"],
        false
    );
    assert_eq!(count(&root.database(), "graphql_schemas"), 1);

    let listed = c.ok("list_graphql_operations", this.clone());
    assert_eq!(
        each(&listed["operations"], "name"),
        ["user", "users", "createUser"]
    );
    let examples = each(&listed["operations"], "example_query");
    assert_eq!(
        examples,
        [
            "query Test_user($id: ID!) { user(id: $id) { id name } }",
            "query Test_users { users { edges { node { id name } } } }",
            "mutation Test_createUser($input: NewUser!) { createUser(input: $input) { id name } }",
        ]
    );
    assert_eq!(
        each(&listed["operations"], "example_variables"),
        [
            json!({"id": "{{user_id}}"}),
            json!({}),
            json!({"input": {"name": "string", "roles": ["ADMIN"]}}),
        ]
    );
    let page = c.ok(
        "list_graphql_operations",
        json!({"api_id": api, "search": "USER", "limit": 1, "offset": 2}),
    );
    assert_eq!(
        (&page["total"], list(&page["operations"]).len()),
        (&json!(3), 1)
    );

    let run = |query: &Value, id: &str| {
        c.ok(
            "execute_graphql",
            json!({"api_id": api, "query": query, "variables": {"id": id}}),
        )
    };
    let good = run(&examples[0], "7");
    assert_eq!(
        (&good["succeeded"], &good["graphql_errors"]),
        (&json!(true), &json!([]))
    );
    assert_eq!(good["response_body"]["data"]["user"]["name"], "Ann");
    let bad = run(&examples[0], "8");
    assert_eq!(
        (&bad["succeeded"], &bad["status_code"]),
        (&json!(false), &json!(200))
    );
    let error = text(&bad["graphql_errors"][0]);
    assert!(
        error.contains("No such user") && !error.contains(TOKEN),
        "{error}"
    );

    let queries = c.drafts("generate_graphql_tests", this.clone());
    assert!(text(&queries["notes"][0]).contains("1 mutations"));
    c.fails(
        "generate_graphql_tests",
        json!({"api_id": api, "operations": ["nope"]}),
        "nope",
    );
    let all = c.drafts(
        "generate_graphql_tests",
        json!({"api_id": api, "include_mutations": true}),
    );
    assert_eq!(
        each(&all["test_cases"], "name"),
        [
            "query user: valid request succeeds",
            "query user: missing argument id",
            "query users: valid request succeeds",
            "query users: argument first: not a valid Int",
            "query users: argument role: not a valid Role",
            "mutation createUser: valid request succeeds",
            "mutation createUser: missing argument input",
            "mutation createUser: argument input: not a valid NewUser",
        ]
    );
    c.ok(
        "set_request_variables",
        json!({"api_id": api, "variables": {"user_id": "7"}}),
    );
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "graphql", "test_cases": each(&all["test_cases"], "draft_id")}),
    );
    let run = c.ok("run_test_suite", json!({"suite_id": suite["suite_id"]}));
    assert_eq!(
        (&run["passed"], &run["failed"]),
        (&json!(8), &json!(0)),
        "{run}"
    );

    c.ok("unregister_api", this);
    assert_eq!(count(&root.database(), "graphql_schemas"), 0);
}

#[test]
fn saved_introspection_results() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let api = c.register("shop", NOWHERE);
    let from =
        |path: &str, file: &str| json!({"api_id": api, "path": path, "introspection_path": file});
    fs::write(
        root.join("schema.json"),
        json!({"data": {"__schema": schema()}}).to_string(),
    )
    .unwrap();
    fs::write(root.join("other.json"), "{}").unwrap();
    c.fails(
        "discover_graphql_schema",
        json!({"api_id": api}),
        "Could not introspect",
    );
    c.fails(
        "discover_graphql_schema",
        from("a", "other.json"),
        "__schema",
    );
    let found = c.ok("discover_graphql_schema", from("a", "schema.json"));
    assert_eq!(
        (&found["path"], &found["query_count"]),
        (&json!("/a"), &json!(2))
    );
    c.ok("discover_graphql_schema", from("/b", "schema.json"));
    c.fails("list_graphql_operations", json!({"api_id": api}), "/a, /b");
    let listed = c.ok(
        "list_graphql_operations",
        json!({"api_id": api, "path": "b"}),
    );
    assert_eq!(listed["total"], 3);
}
