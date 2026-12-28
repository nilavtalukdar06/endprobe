use std::fs;

use serde_json::{Value, json};

use crate::support::{Client, DataDir, list, test_data, tool_definitions};

#[test]
fn tools_are_as_agreed() {
    let found = tool_definitions().clone();
    let path = test_data("tools.json");
    if std::env::var_os("UPDATE_TOOLS").is_some() {
        let lines: Vec<_> = list(&found).iter().map(Value::to_string).collect();
        fs::write(&path, format!("[\n{}\n]\n", lines.join(",\n"))).unwrap();
    }
    let agreed: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let names = |tools: &Value| -> Vec<Value> {
        list(tools)
            .iter()
            .map(|tool| tool["name"].clone())
            .collect()
    };
    assert_eq!(names(&found), names(&agreed));
    for (found, agreed) in list(&found).iter().zip(list(&agreed)) {
        assert_eq!(found, agreed, "{}", agreed["name"]);
    }
}

#[test]
fn clients_are_not_sent_output_schemas() {
    let root = DataDir::new();
    let sent = Client::start(&root).request("tools/list", json!({}))["tools"].take();
    let mut wanted = tool_definitions().clone();
    for tool in wanted.as_array_mut().unwrap() {
        tool.as_object_mut().unwrap().remove("outputSchema");
    }
    assert_eq!(sent, wanted);
    let size = sent.to_string().len();
    assert!(size < 100_000, "the tool list has {size} bytes");
}

fn assert_schema_objects(schema: &Value, path: &str) {
    assert!(
        schema.is_object(),
        "{path} is {schema}, which some clients reject"
    );
    for key in ["properties", "$defs"] {
        for (name, inner) in schema[key].as_object().into_iter().flatten() {
            assert_schema_objects(inner, &format!("{path}.{key}.{name}"));
        }
    }
    if let Some(items) = schema.get("items") {
        assert_schema_objects(items, &format!("{path}.items"));
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        for inner in schema[key].as_array().into_iter().flatten() {
            assert_schema_objects(inner, &format!("{path}.{key}"));
        }
    }
}

#[test]
fn schemas_suit_strict_clients() {
    let found = tool_definitions();
    for tool in list(found) {
        for key in ["inputSchema", "outputSchema"] {
            let path = format!("{}.{key}", tool["name"]);
            assert_eq!(tool[key]["type"], "object", "{path}");
            assert_schema_objects(&tool[key], &path);
        }
    }
}
