use serde_json::{Map, Value};

use crate::compat::{get, head, text};
use crate::schemas::Violation;
use crate::services::checks::contract::{Side, media_matches, schema_violations};
use crate::services::generation::sampling::{flatten, schema_type};
use crate::services::listener::Incoming;
use crate::services::openapi::{Operation, resolve_refs, security_schemes};

const MAX_MESSAGE: usize = 300;
const UNCHECKED_HEADERS: [&str; 3] = ["accept", "content-type", "authorization"];

pub fn missing_credentials(
    document: &Value,
    operation: &Operation,
    incoming: &Incoming,
) -> Option<String> {
    let alternatives = operation
        .security
        .as_ref()
        .filter(|list| !list.is_empty())?;
    let schemes = security_schemes(document);
    let query = incoming.query_pairs();
    let has = |name: &String| {
        let Some(scheme) = schemes.get(name) else {
            return true;
        };
        let part = |key: &str| get(scheme, key).and_then(Value::as_str).unwrap_or_default();
        if part("type") != "apiKey" {
            return incoming.header("authorization").is_some();
        }
        match part("in") {
            "query" => query.iter().any(|(name, _)| name == part("name")),
            "cookie" => incoming.header("cookie").is_some_and(|cookies| {
                let names = cookies.split(';').filter_map(|pair| pair.split_once('='));
                names
                    .into_iter()
                    .any(|(name, _)| name.trim() == part("name"))
            }),
            _ => incoming.header(&part("name").to_lowercase()).is_some(),
        }
    };
    let names = |alternative: &Value| -> Vec<String> {
        let schemes = alternative.as_object().into_iter().flat_map(Map::keys);
        schemes.cloned().collect()
    };
    if alternatives.iter().any(|one| names(one).iter().all(has)) {
        return None;
    }
    let wanted: Vec<_> = alternatives
        .iter()
        .map(|one| names(one).join(" and "))
        .collect();
    Some(format!(
        "Credentials are missing: {}. The mock accepts any value; create it with require_auth \
         false to skip this check",
        wanted.join(", or ")
    ))
}

pub fn path_values(template: &str, path: &str) -> Vec<(String, String)> {
    let parts = template.trim_end_matches('/').split('/');
    parts
        .zip(path.trim_end_matches('/').split('/'))
        .filter_map(|(part, value)| {
            let name = part.strip_prefix('{')?.strip_suffix('}')?;
            (!name.contains(['{', '}'])).then(|| (name.to_string(), value.to_string()))
        })
        .collect()
}

pub fn typed(schema: &Value, value: &str) -> Value {
    let parsed = match schema_type(&flatten(schema)) {
        Some("integer") => value.parse::<i64>().ok().map(Value::from),
        Some("number") => value.parse::<f64>().ok().map(Value::from),
        Some("boolean") => value.parse::<bool>().ok().map(Value::from),
        _ => None,
    };
    parsed.unwrap_or_else(|| value.into())
}

fn typed_values(schema: &Value, values: &[&str]) -> Value {
    let flat = flatten(schema);
    if schema_type(&flat) != Some("array") {
        return typed(schema, values.last().unwrap_or(&""));
    }
    let items = flat.get("items").unwrap_or(&Value::Null);
    let parts: Vec<_> = match values {
        [one] => one.split(',').collect(),
        many => many.to_vec(),
    };
    parts.into_iter().map(|part| typed(items, part)).collect()
}

struct Problems<'a> {
    document: &'a Value,
    found: Vec<Violation>,
}

impl Problems<'_> {
    fn add(&mut self, location: impl Into<String>, rule: &str, message: impl Into<String>) {
        self.found.push(Violation {
            location: location.into(),
            message: message.into(),
            rule: rule.into(),
        });
    }

    fn check(&mut self, place: &str, schema: &Value, value: &Value) {
        let show = |text: &str| head(text, MAX_MESSAGE).to_string();
        let result = schema_violations(self.document, schema, Side::Request, value, &show);
        let Ok((_, violations)) = result else { return };
        self.found
            .extend(violations.into_iter().map(|violation| Violation {
                location: violation.location.replacen("body", place, 1),
                ..violation
            }));
    }
}

pub fn violations(
    document: &Value,
    operation: &Operation,
    path: &str,
    incoming: &Incoming,
) -> Vec<Violation> {
    let mut problems = Problems {
        document,
        found: Vec::new(),
    };
    parameters(&mut problems, operation, path, incoming);
    body(&mut problems, operation, incoming);
    problems.found
}

fn parameters(problems: &mut Problems, operation: &Operation, path: &str, incoming: &Incoming) {
    let (query, path) = (incoming.query_pairs(), path_values(&operation.path, path));
    let parameters = resolve_refs(problems.document, operation.parameters()).0;
    for parameter in parameters.as_array().into_iter().flatten() {
        let (name, schema) = (text(&parameter["name"]), &parameter["schema"]);
        let kind = text(&parameter["in"]);
        let named = |pairs: &'_ [(String, String)]| -> Vec<String> {
            let found = pairs.iter().filter(|(other, _)| *other == name);
            found.map(|(_, value)| value.clone()).collect()
        };
        let values = match kind.as_str() {
            "query" => named(&query),
            "path" => named(&path),
            "header" if !UNCHECKED_HEADERS.contains(&name.to_lowercase().as_str()) => {
                let value = incoming.header(&name.to_lowercase());
                value.into_iter().map(str::to_string).collect()
            }
            _ => continue,
        };
        let is_object = schema_type(&flatten(schema)) == Some("object");
        let place = format!("{kind}.{name}");
        if values.is_empty() {
            if kind != "path" && !is_object && parameter["required"] == true {
                problems.add(place, "required", "It is required");
            }
        } else if !is_object && schema.as_object().is_some_and(|schema| !schema.is_empty()) {
            let values: Vec<_> = values.iter().map(String::as_str).collect();
            problems.check(&place, schema, &typed_values(schema, &values));
        }
    }
}

fn body(problems: &mut Problems, operation: &Operation, incoming: &Incoming) {
    let documented = operation.body();
    let Some(content) = documented["content"].as_object().filter(|c| !c.is_empty()) else {
        return;
    };
    if incoming.body.is_empty() {
        if documented["required"] == true {
            problems.add("body", "required", "A body is required");
        }
        return;
    }
    let media = incoming.header("content-type").unwrap_or_default();
    let media = media.split(';').next().unwrap_or_default().trim();
    let media = media.to_lowercase();
    let Some((_, schema)) = content.iter().find(|(key, _)| media_matches(key, &media)) else {
        let listed: Vec<_> = content.keys().map(String::as_str).collect();
        let got = if media.is_empty() { "none" } else { &media };
        let message = format!("Got {got}; documented: {}", listed.join(", "));
        return problems.add("headers.content-type", "content-type", message);
    };
    if media.contains("json") {
        match serde_json::from_slice(&incoming.body) {
            Ok(body) if schema.as_object().is_some_and(|schema| !schema.is_empty()) => {
                problems.check("body", schema, &body);
            }
            Ok(_) => {}
            Err(error) => problems.add("body", "json", format!("It is not valid JSON: {error}")),
        }
    } else if media == "application/x-www-form-urlencoded" {
        let schema = resolve_refs(problems.document, schema).0;
        let properties = flatten(&schema).get("properties").cloned();
        let mut fields: Map<String, Value> = Map::new();
        for (name, value) in url::form_urlencoded::parse(&incoming.body) {
            let property = properties.as_ref().and_then(|all| get(all, &name));
            let value = typed_values(property.unwrap_or(&Value::Null), &[&value]);
            match (fields.get_mut(name.as_ref()), value) {
                (Some(Value::Array(all)), Value::Array(more)) => all.extend(more),
                (_, value) => drop(fields.insert(name.into_owned(), value)),
            }
        }
        problems.check("body", &schema, &fields.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_is_typed_by_its_schema() {
        let list = json!({"type": "array", "items": {"type": "integer"}});
        assert_eq!(typed_values(&list, &["1,2"]), json!([1, 2]));
        assert_eq!(typed_values(&list, &["1", "x"]), json!([1, "x"]));
        assert_eq!(typed(&json!({"type": "boolean"}), "true"), json!(true));
        assert_eq!(typed(&json!({"type": "string"}), "5"), json!("5"));
        assert_eq!(
            path_values("/a/{id}/b/{x}.pdf", "/a/7/b/y.pdf"),
            [("id".to_string(), "7".to_string())]
        );
    }
}
