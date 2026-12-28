use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::context::EndpointContext;
use super::patterns::matching;
use super::sampling::{
    Schema, declared_value, flatten, is_file, property, required, sample, schema_type,
};
use crate::compat::{quote, text, truthy};
use crate::models::{Level, Operator, Phase, TestType};
use crate::schemas::{AssertionSpec, Params, RequestTemplate, StepSpec, TestCaseSpec};
use crate::services::execution::multipart::{FILE, is_multipart};
use crate::services::execution::templating::repeated;

pub static PATH_PARAMETER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^{}]+)\}").unwrap());
static LOGIN_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:log|sign)[-_]?in|tokens?|sessions?|authenticate)$").unwrap()
});

static SIGN_OUT_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:log|sign)[-_]?(?:out|off)$").unwrap());
static UNIQUE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:user_?name|login|handle|nick_?name|slug|sku|sub_?domain|code|isbn|serial|serial_?number|reference|external_?id)$")
        .unwrap()
});
static TITLE_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|_)(?:name|title|label|key)$|Name$").unwrap());
const PASSWORD: &str = "Passw0rd!2025";
const UNIQUE_LENGTH: u64 = 12;
const EMAIL_LENGTH: u64 = 24;

pub fn is_sign_out(context: &EndpointContext) -> bool {
    let path = context.operation.path.trim_end_matches('/');
    SIGN_OUT_PATH.is_match(path)
}

fn is_email(name: &str, schema: &Schema) -> bool {
    schema.get("format").is_some_and(|format| format == "email")
        || !schema.contains_key("format") && name.to_lowercase().ends_with("email")
}

pub fn is_unique(name: &str, schema: &Schema, has_conflicts: bool) -> bool {
    let is_plain = !["enum", "const", "format"]
        .iter()
        .any(|key| schema.contains_key(*key));
    let is_shaped = schema.contains_key("pattern");
    let named =
        UNIQUE_NAME.is_match(name) || has_conflicts && (is_shaped || TITLE_NAME.is_match(name));
    schema_type(schema) == Some("string") && (is_email(name, schema) || is_plain && named)
}

fn unique_value(name: &str, schema: &Schema, has_conflicts: bool) -> Option<Value> {
    if !is_unique(name, schema, has_conflicts) {
        return None;
    }
    let limit = |key: &str| schema.get(key).and_then(Value::as_u64);
    let most = limit("maxLength").unwrap_or(u64::MAX);
    if is_email(name, schema) {
        return (most >= EMAIL_LENGTH).then(|| "{{$email}}".into());
    }
    if let Some(pattern) = schema.get("pattern").and_then(Value::as_str)
        && !Regex::new(pattern).is_ok_and(|pattern| pattern.is_match("t3f9a1b2c3d4"))
    {
        return matching(pattern, limit("minLength").unwrap_or(0), most, true).map(Value::from);
    }
    let least = limit("minLength").unwrap_or(0);
    let size = UNIQUE_LENGTH.max(least).min(most);
    Some(match size {
        UNIQUE_LENGTH => "{{$unique}}".into(),
        size => format!("{{{{$unique:{size}}}}}").into(),
    })
}

fn fill_in(body: &mut Value, schema: &Schema, has_conflicts: bool) {
    for (name, value) in body.as_object_mut().into_iter().flatten() {
        let property = property(schema, name);
        if value.is_object() {
            fill_in(value, &property, has_conflicts);
        } else if let Some(unique) = unique_value(name, &property, has_conflicts) {
            *value = unique;
        } else if name.to_lowercase().contains("password") && declared_value(&property).is_none() {
            let limit = |key: &str| property.get(key).and_then(Value::as_u64);
            let least = limit("minLength").unwrap_or(0);
            let known = PASSWORD.len() as u64;
            let pattern = property.get("pattern").and_then(Value::as_str);
            let is_allowed = pattern
                .is_none_or(|pattern| Regex::new(pattern).is_ok_and(|p| p.is_match(PASSWORD)));
            if is_allowed && limit("maxLength").is_none_or(|most| most >= known.max(least)) {
                *value = format!("{PASSWORD}{}", repeated(least.saturating_sub(known))).into();
            }
        }
    }
}

pub fn has_conflicts(context: &EndpointContext) -> bool {
    context.operation.response_schema.contains_key("409")
}

pub fn is_credential(name: &str) -> bool {
    ["email", "username", "password"].contains(&name.to_lowercase().as_str())
}

pub fn variable_name(name: &str) -> String {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
    let name: String = name
        .chars()
        .map(|c| if allowed(c) { c } else { '_' })
        .collect();
    let name = name.trim_start_matches(|c: char| ".-0123456789".contains(c));
    if name.is_empty() {
        "value".to_string()
    } else {
        name.to_string()
    }
}

pub fn placeholder(name: &str) -> String {
    format!("{{{{{}}}}}", variable_name(name))
}

fn is_form_type(kind: &str) -> bool {
    kind.contains("x-www-form-urlencoded") || is_multipart(kind)
}

fn add_files(body: &mut Value, schema: &Schema) {
    let file = json!({FILE: {"filename": "sample.txt", "content": "sample"}});
    for (name, value) in body.as_object_mut().into_iter().flatten() {
        let property = property(schema, name);
        if is_file(&property) {
            *value = file.clone();
        } else if is_file(&flatten(property.get("items").unwrap_or(&Value::Null))) {
            *value = json!([file]);
        }
    }
}

#[derive(Clone)]
pub struct Baseline<'a> {
    pub context: &'a EndpointContext,
    pub path: Map<String, Value>,
    pub query: Map<String, Value>,
    pub headers: Map<String, Value>,
    pub body: Value,
    pub body_schema: Option<Schema>,
}

impl Baseline<'_> {
    pub fn is_form(&self) -> bool {
        let content_type = self.headers.get("Content-Type").and_then(Value::as_str);
        content_type.is_some_and(is_form_type)
    }

    pub fn is_login(&self) -> bool {
        let operation = &self.context.operation;
        let last = operation
            .path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default();
        let mut fields = self.body.as_object().into_iter().flat_map(Map::keys);
        operation.method == "POST"
            && LOGIN_PATH.is_match(last)
            && fields.any(|name| name.eq_ignore_ascii_case("password"))
    }

    pub fn request(&self, use_auth: bool) -> RequestTemplate {
        let operation = &self.context.operation;
        let path = PATH_PARAMETER.replace_all(&operation.path, |found: &regex::Captures<'_>| {
            let value = self
                .path
                .get(&found[1])
                .map_or_else(|| placeholder(&found[1]), text);
            if value.starts_with("{{") {
                value
            } else {
                quote(&value, "")
            }
        });
        RequestTemplate {
            auth_as: None,
            websocket: None,
            method: operation.method.clone(),
            url: format!("{}{path}", self.context.path_prefix),
            headers: self.headers.clone(),
            params: Params(self.query.clone()),
            body: self.body.clone(),
            use_auth,
        }
    }
}

pub fn build_baseline(context: &EndpointContext) -> Baseline<'_> {
    let mut baseline = Baseline {
        context,
        path: Map::new(),
        query: Map::new(),
        headers: Map::new(),
        body: Value::Null,
        body_schema: None,
    };
    for parameter in context.parameters() {
        let name = text(&parameter["name"]);
        let schema = &parameter["schema"];
        match text(&parameter["in"]).as_str() {
            "path" => {
                let declared = declared_value(&flatten(schema)).cloned();
                let value = declared.unwrap_or_else(|| placeholder(&name).into());
                baseline.path.insert(name, value);
            }
            _ if !truthy(&parameter["required"]) => {}
            "query" => drop(baseline.query.insert(name, sample(schema))),
            "header" if !name.eq_ignore_ascii_case("authorization") => {
                baseline.headers.insert(name, text(&sample(schema)).into());
            }
            _ => {}
        }
    }

    if let Some(content) = context.body_content() {
        let json = content.get_key_value("application/json");
        if let Some((media, schema)) = json.or_else(|| content.iter().next()) {
            let is_form = is_form_type(media);
            if media.contains("json") || is_form {
                baseline.body = sample(schema);
                let flat = flatten(schema);
                if is_multipart(media) {
                    add_files(&mut baseline.body, &flat);
                }
                fill_in(&mut baseline.body, &flat, has_conflicts(context));
                baseline.body_schema = Some(flat);
            }
            if is_form {
                baseline
                    .headers
                    .insert("Content-Type".into(), media.as_str().into());
            }
        }
    }
    if baseline.is_login()
        && let Some(body) = baseline.body.as_object_mut()
    {
        for (name, value) in body.iter_mut().filter(|(name, _)| is_credential(name)) {
            *value = placeholder(&name.to_lowercase()).into();
        }
    }
    baseline
}

fn documented_statuses(context: &EndpointContext, class: char) -> BTreeSet<u16> {
    let statuses = context.operation.response_schema.keys();
    let exact = statuses.filter(|status| status.len() == 3 && status.starts_with(class));
    exact.filter_map(|status| status.parse().ok()).collect()
}

pub fn success_status(context: &EndpointContext) -> AssertionSpec {
    let codes = documented_statuses(context, '2');
    if codes.is_empty() {
        return status_assertion([200, 201, 204]);
    }
    status_assertion(codes)
}

pub fn status_assertion(codes: impl IntoIterator<Item = u16>) -> AssertionSpec {
    let codes: Vec<_> = codes.into_iter().collect();
    match codes[..] {
        [code] => AssertionSpec::new("status", Operator::Equals, code),
        _ => AssertionSpec::new("status", Operator::In, codes),
    }
}

pub fn rejected_status(context: &EndpointContext, extra: &[u16]) -> AssertionSpec {
    let mut codes = documented_statuses(context, '4');
    codes.retain(|code| ![401, 403, 404, 409, 429].contains(code));
    codes.extend([400, 422]);
    codes.extend(extra);
    status_assertion(codes)
}

pub fn body_assertions(context: &EndpointContext) -> Vec<AssertionSpec> {
    let schema = flatten(context.success_schema());
    let Some(kind @ ("object" | "array")) = schema_type(&schema) else {
        return Vec::new();
    };
    let mut assertions = vec![AssertionSpec::new("body", Operator::Type, kind)];
    for name in required(&schema).iter().take(10) {
        let field = format!("body[\"{name}\"]");
        assertions.push(AssertionSpec::new(
            field.clone(),
            Operator::Exists,
            Value::Null,
        ));
        let property = property(&schema, name);
        let nullable = property.get("nullable").is_some_and(truthy);
        if let (Some(kind), false) = (schema_type(&property), nullable) {
            assertions.push(AssertionSpec::new(field, Operator::Type, kind));
        }
    }
    assertions
}

pub struct NewCase<'a> {
    pub title: &'a str,
    pub description: Option<&'a str>,
    pub test_type: TestType,
    pub priority: Level,
    pub request: RequestTemplate,
    pub assertions: Vec<AssertionSpec>,
}

pub fn make_case(context: &EndpointContext, case: NewCase<'_>) -> TestCaseSpec {
    TestCaseSpec {
        api_id: context.api_id,
        name: format!("{}: {}", context.label(), case.title),
        description: case.description.map(str::to_string),
        test_type: case.test_type,
        priority: case.priority,
        phase: Phase::Test,
        steps: vec![StepSpec {
            name: context.label(),
            endpoint_id: Some(context.endpoint_id),
            request: case.request,
            extract: Map::new(),
            assertions: case.assertions,
            timeout_ms: None,
            parallel: None,
        }],
    }
}

pub fn happy_path_cases(context: &EndpointContext) -> Vec<TestCaseSpec> {
    let mut assertions = vec![success_status(context)];
    assertions.extend(body_assertions(context));
    vec![make_case(
        context,
        NewCase {
            title: "valid request succeeds",
            description: None,
            test_type: TestType::HappyPath,
            priority: Level::High,
            request: build_baseline(context).request(true),
            assertions,
        },
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_variables() {
        assert_eq!(variable_name("user id"), "user_id");
        assert_eq!(variable_name("-1.x$"), "x_");
        assert_eq!(variable_name("12"), "value");
        assert_eq!(placeholder("id"), "{{id}}");
    }
}
