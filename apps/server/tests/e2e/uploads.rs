use std::fs;

use serde_json::{Value, json};

use crate::mock::{Mock, Response};
use crate::support::{
    Client, DataDir, assert_not_stored, case, each, list, status, step, text, with,
};

const PICTURE: &[u8] = b"\x89PNG\r\n\x00\xff\xfepicture-content";

fn shop() -> Mock {
    let form = json!({"type": "object", "required": ["title", "photo"], "properties": {
        "title": {"type": "string", "maxLength": 9},
        "photo": {"type": "string", "format": "binary", "maxLength": 100},
        "extras": {"type": "array", "items": {"type": "string", "format": "binary"}}
    }});
    let spec = json!({
        "openapi": "3.0.0", "info": {"title": "Shop", "version": "1"},
        "paths": {"/photos": {"post": {
            "requestBody": {"content": {"multipart/form-data": {"schema": form}}},
            "responses": {"201": {"description": "made"}, "422": {"description": "wrong"}}
        }}}
    });
    Mock::start(move |request| match &*request.path {
        "/openapi.json" => Response::json(200, spec.clone()),
        _ if !request
            .header("content-type")
            .is_some_and(|kind| kind.starts_with("multipart/form-data; boundary=")) =>
        {
            Response::json(415, json!({}))
        }
        _ => {
            let has = |name: &str| {
                request
                    .body
                    .contains(&format!("form-data; name=\"{name}\""))
            };
            let long = request.body.contains("aaaaaaaaaa");
            let complete = has("title") && has("photo") && !long;
            Response::json(if complete { 201 } else { 422 }, json!({"id": 1}))
        }
    })
}

#[test]
fn files_are_uploaded() {
    let (root, mock) = (DataDir::new(), shop());
    let c = Client::start(&root);
    let api = c.register("shop", &mock.url);
    fs::write(root.join("a \"b\".png"), PICTURE).unwrap();

    let request = json!({
        "method": "POST", "url": "/photos", "api_id": api,
        "headers": {"content-type": "multipart/form-data"},
        "body": {"title": "Sea", "photo": {"$file": {"path": "a \"b\".png"}}}
    });
    let sent = c.ok("execute_request", request.clone());
    assert_eq!(sent["status_code"], 201);
    let received = mock.last();
    let kind = received.header("content-type").unwrap();
    let boundary = kind.split_once("boundary=").unwrap().1;
    let mut expected = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nSea\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"photo\"; \
         filename=\"a %22b%22.png\"\r\nContent-Type: image/png\r\n\r\n"
    )
    .into_bytes();
    expected.extend_from_slice(PICTURE);
    expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    assert_eq!(received.raw, expected);

    let details = c.ok(
        "get_execution_details",
        json!({"execution_id": sent["execution_id"]}),
    );
    assert_eq!(details["request_body"], request["body"]);
    assert_not_stored(&root.database(), &["picture-content"]);

    for (body, problem) in [
        (json!({"f": {"$file": {"path": "../x"}}}), "no file"),
        (json!({"f": {"$file": {"path": "/etc/hosts"}}}), "outside"),
        (json!({"f": {"$file": {"path": "app.db"}}}), "own data"),
        (json!([1]), "must be an object"),
    ] {
        c.fails(
            "execute_request",
            with(request.clone(), json!({"body": body})),
            problem,
        );
    }
}

#[test]
fn upload_tests_are_generated_and_exported() {
    let (root, mock) = (DataDir::new(), shop());
    let c = Client::start(&root);
    let api = c.register("shop", &mock.url);
    c.ok("discover_api", json!({"api_id": api}));
    let happy = c.drafts(
        "generate_test_cases",
        json!({"api_id": api, "endpoints": ["POST /photos"], "test_types": ["happy_path"]}),
    )["test_cases"]
        .take();
    let photo = &happy[0]["steps"][0]["request"]["body"]["photo"];
    assert_eq!(photo["$file"]["content"], "sample", "{happy}");
    let edge = c.drafts(
        "generate_edge_cases",
        json!({"endpoint_id": happy[0]["steps"][0]["endpoint_id"]}),
    )["test_cases"]
        .take();
    let names: Vec<_> = each(&edge, "name");
    assert!(
        names
            .iter()
            .any(|name| text(name).ends_with("missing body field photo"))
    );
    assert!(
        !names.iter().any(|name| text(name).contains("body photo:")),
        "{names:?}"
    );

    fs::write(root.join("a.png"), PICTURE).unwrap();
    let mut own = step("POST", "/photos", &[status(201)]);
    own["request"]["headers"] = json!({"Content-Type": "multipart/form-data"});
    own["request"]["body"] =
        json!({"title": "Sea", "n": [1, 2], "photo": {"$file": {"path": "a.png"}}});
    let mut cases = list(&happy).clone();
    cases.extend(list(&edge).clone());
    cases.push(case(&api, "own", &[own]));
    let count = cases.len();
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "uploads", "test_cases": cases}),
    );
    let run = c.ok("run_test_suite", json!({"suite_id": suite["suite_id"]}));
    assert_eq!(
        (&run["passed"], &run["failed"]),
        (&json!(count), &json!(0)),
        "{run}"
    );

    let export = c.ok(
        "export_postman_collection",
        json!({"suite_id": suite["suite_id"]}),
    );
    assert!(export["notes"].to_string().contains("'photo'"), "{export}");
    let file = fs::read_to_string(text(&export["path"])).unwrap();
    let collection: Value = serde_json::from_str(&file).unwrap();
    let last = &list(&collection["item"]).last().unwrap()["item"][0]["request"];
    assert_eq!(
        last["body"],
        json!({"mode": "formdata", "formdata": [
            {"key": "title", "value": "Sea", "type": "text"},
            {"key": "n", "value": "1", "type": "text"},
            {"key": "n", "value": "2", "type": "text"},
            {"key": "photo", "type": "file", "src": "a.png"}
        ]})
    );
    assert_eq!(last["header"], json!([]));
    let schema: Value = serde_json::from_str(
        &fs::read_to_string(crate::support::test_data(
            "postman-collection-2.1.schema.json",
        ))
        .unwrap(),
    )
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<_> = validator
        .iter_errors(&collection)
        .map(|error| error.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}
