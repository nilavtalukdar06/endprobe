use std::collections::HashMap;

use serde_json::{Value, json};

use crate::compat::text;
use crate::services::generation::builder::placeholder;

const MAX_INPUT_DEPTH: usize = 6;
const MAX_SELECTION_DEPTH: usize = 4;
const MAX_LEAVES: usize = 20;
const MAX_NESTED: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Query,
    Mutation,
    Subscription,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Query => "query",
            Kind::Mutation => "mutation",
            Kind::Subscription => "subscription",
        }
    }

    fn root(self) -> &'static str {
        match self {
            Kind::Query => "queryType",
            Kind::Mutation => "mutationType",
            Kind::Subscription => "subscriptionType",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Operation<'a> {
    pub kind: Kind,
    pub field: &'a Value,
}

impl<'a> Operation<'a> {
    pub fn name(&self) -> &'a str {
        name(self.field)
    }

    pub fn arguments(&self) -> &'a [Value] {
        items(self.field, "args")
    }
}

pub struct Schema<'a> {
    document: &'a Value,
    types: HashMap<&'a str, &'a Value>,
}

pub fn name(node: &Value) -> &str {
    node["name"].as_str().unwrap_or_default()
}

fn kind(node: &Value) -> &str {
    node["kind"].as_str().unwrap_or_default()
}

fn items<'a>(node: &'a Value, key: &str) -> &'a [Value] {
    node[key].as_array().map_or(&[], Vec::as_slice)
}

pub fn type_text(node: &Value) -> String {
    match kind(node) {
        "NON_NULL" => format!("{}!", type_text(&node["ofType"])),
        "LIST" => format!("[{}]", type_text(&node["ofType"])),
        _ => name(node).to_string(),
    }
}

pub fn is_required(input: &Value) -> bool {
    kind(&input["type"]) == "NON_NULL" && input["defaultValue"].is_null()
}

pub fn without_non_null(node: &Value) -> &Value {
    if kind(node) == "NON_NULL" {
        &node["ofType"]
    } else {
        node
    }
}

fn innermost(node: &Value) -> &Value {
    match kind(node) {
        "NON_NULL" | "LIST" => innermost(&node["ofType"]),
        _ => node,
    }
}

impl<'a> Schema<'a> {
    pub fn new(document: &'a Value) -> Self {
        let types = items(document, "types")
            .iter()
            .map(|node| (name(node), node))
            .collect();
        Schema { document, types }
    }

    pub fn operations(&self, kind: Kind) -> Vec<Operation<'a>> {
        let root = name(&self.document[kind.root()]);
        let fields = self
            .types
            .get(root)
            .map_or(&[][..], |node| items(node, "fields"));
        fields
            .iter()
            .map(|field| Operation { kind, field })
            .collect()
    }

    pub fn type_count(&self) -> usize {
        self.types
            .keys()
            .filter(|name| !name.starts_with("__"))
            .count()
    }

    fn enum_value(&self, name: &str) -> Value {
        let node = self.types.get(name).copied().unwrap_or(&Value::Null);
        items(node, "enumValues")
            .first()
            .map_or(Value::Null, |value| value["name"].clone())
    }

    pub fn sample(&self, node: &Value, label: &str) -> Value {
        self.sample_at(node, label, 0)
    }

    fn sample_at(&self, node: &Value, label: &str, depth: usize) -> Value {
        if depth > MAX_INPUT_DEPTH {
            return Value::Null;
        }
        match kind(node) {
            "NON_NULL" => self.sample_at(&node["ofType"], label, depth),
            "LIST" => json!([self.sample_at(&node["ofType"], label, depth + 1)]),
            "ENUM" => self.enum_value(name(node)),
            "INPUT_OBJECT" => {
                let declared = self.types.get(name(node)).copied().unwrap_or(&Value::Null);
                items(declared, "inputFields")
                    .iter()
                    .filter(|field| is_required(field))
                    .map(|field| {
                        let own = name(field);
                        (
                            own.to_string(),
                            self.sample_at(&field["type"], own, depth + 1),
                        )
                    })
                    .collect()
            }
            _ => scalar(name(node), label),
        }
    }

    pub fn wrong_value(&self, node: &Value) -> Option<Value> {
        let node = without_non_null(node);
        Some(match (kind(node), name(node)) {
            ("ENUM", _) => json!("__NOT_AN_OPTION__"),
            ("INPUT_OBJECT", _) => json!("not-an-object"),
            ("SCALAR", "Int" | "Float") => json!("not-a-number"),
            ("SCALAR", "Boolean") => json!("not-a-boolean"),
            ("SCALAR", "String") => json!(12345),
            _ => return None,
        })
    }

    fn selection(&self, node: &Value, depth: usize) -> Option<String> {
        let node = innermost(node);
        if matches!(kind(node), "SCALAR" | "ENUM") {
            return Some(String::new());
        }
        let declared = self.types.get(name(node)).copied().unwrap_or(&Value::Null);
        let fields: Vec<_> = items(declared, "fields")
            .iter()
            .filter(|field| field["isDeprecated"] != true)
            .filter(|field| !items(field, "args").iter().any(is_required))
            .collect();
        let is_leaf =
            |field: &&&Value| matches!(kind(innermost(&field["type"])), "SCALAR" | "ENUM");
        let mut chosen: Vec<String> = fields
            .iter()
            .filter(is_leaf)
            .take(MAX_LEAVES)
            .map(|field| name(field).to_string())
            .collect();
        if chosen.is_empty() && depth < MAX_SELECTION_DEPTH {
            let nested = fields.iter().filter_map(|field| {
                let inner = self.selection(&field["type"], depth + 1)?;
                Some(format!("{}{inner}", name(field)))
            });
            chosen = nested.take(MAX_NESTED).collect();
        }
        if chosen.is_empty() {
            if depth > 0 {
                return None;
            }
            chosen.push("__typename".into());
        }
        Some(format!(" {{ {} }}", chosen.join(" ")))
    }

    pub fn query(&self, operation: &Operation<'_>, arguments: &[&Value]) -> String {
        let join = |parts: Vec<String>| match parts.is_empty() {
            true => String::new(),
            false => format!("({})", parts.join(", ")),
        };
        let declared = arguments
            .iter()
            .map(|a| format!("${}: {}", name(a), type_text(&a["type"])));
        let passed = arguments.iter().map(|a| format!("{0}: ${0}", name(a)));
        let field = operation.name();
        format!(
            "{} Test_{field}{} {{ {field}{}{} }}",
            operation.kind.as_str(),
            join(declared.collect()),
            join(passed.collect()),
            self.selection(&operation.field["type"], 0)
                .unwrap_or_default(),
        )
    }

    pub fn variables(&self, operation: &Operation<'_>, arguments: &[&Value]) -> Value {
        arguments
            .iter()
            .map(|argument| {
                let own = name(argument);
                let label = if own.eq_ignore_ascii_case("id") {
                    format!("{}_id", operation.name())
                } else {
                    own.to_string()
                };
                (own.to_string(), self.sample(&argument["type"], &label))
            })
            .collect()
    }
}

fn scalar(name: &str, label: &str) -> Value {
    match name.to_lowercase().as_str() {
        "id" => placeholder(label).into(),
        "int" | "long" | "bigint" => json!(1),
        "float" | "decimal" => json!(1.5),
        "boolean" => json!(true),
        "date" => json!("2025-01-15"),
        "datetime" | "timestamp" => json!("2025-01-15T10:30:00Z"),
        "uuid" => json!("3fa85f64-5717-4562-b3fc-2c963f66afa6"),
        "email" | "emailaddress" => json!("{{$email}}"),
        "url" | "uri" => json!("https://example.com/resource"),
        "json" | "jsonobject" => json!({}),
        _ => match label.to_lowercase() {
            label if label.ends_with("email") => json!("{{$email}}"),
            label if label.contains("password") => json!("Passw0rd!2025"),
            label if ["username", "handle", "slug", "sku"].contains(&label.as_str()) => {
                json!("{{$unique}}")
            }
            _ => json!("string"),
        },
    }
}

pub fn description(node: &Value) -> Option<String> {
    let found = &node["description"];
    (!found.is_null()).then(|| text(found))
}
