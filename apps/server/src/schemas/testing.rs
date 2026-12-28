use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::execution::{strings_schema, yes};
use super::{BaselineSummary, Params, Strings, WebSocketScript};
use crate::models::{Id, Level, Operator, Phase, TestType, Time};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssertionSpec {
    #[schemars(
        description = "status, duration_ms, headers.<name>, cookies.<name> or body.<path>. With parallel also succeeded, the number of 2xx replies, and statuses"
    )]
    pub field: String,
    pub operator: Operator,
    #[schemars(
        description = "May use {{variables}}. length compares a length; matches and not_matches take a regular expression, applied to JSON text for an object or list"
    )]
    #[serde(default)]
    pub expected: Value,
}

impl AssertionSpec {
    pub fn new(field: impl Into<String>, operator: Operator, expected: impl Into<Value>) -> Self {
        AssertionSpec {
            field: field.into(),
            operator,
            expected: expected.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestTemplate {
    pub method: String,
    #[schemars(description = "Path relative to the API's base URL")]
    pub url: String,
    #[serde(default)]
    #[schemars(schema_with = "strings_schema")]
    pub headers: Strings,
    #[serde(default)]
    pub params: Params,
    #[schemars(
        description = "Object or array sent as JSON; string as is. With a Content-Type header of multipart/form-data, an object of fields, where a file is {\"$file\": {\"path\": \"a.png\"}} or has content or content_base64 in place of path, and optionally filename and content_type"
    )]
    #[serde(default)]
    pub body: Value,
    #[serde(default = "yes")]
    pub use_auth: bool,
    #[schemars(description = "Send as this login from configure_auth in place of the default one")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_as: Option<String>,
    #[schemars(
        description = "Open a WebSocket at url and follow a script, with method GET and no body. Assert on body.replies[n] (the message that met the nth expect), body.messages[n].data and body.close_code; status is 101 once connected"
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websocket: Option<WebSocketScript>,
}

impl Default for RequestTemplate {
    fn default() -> Self {
        RequestTemplate {
            method: String::new(),
            url: String::new(),
            headers: Strings::default(),
            params: Params::default(),
            body: Value::Null,
            use_auth: true,
            auth_as: None,
            websocket: None,
        }
    }
}

impl RequestTemplate {
    pub fn is_empty(&self) -> bool {
        self.method.is_empty() && self.url.is_empty()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReceiveSpec {
    #[schemars(
        description = "Wait for an email to this address, such as {{$email}}. Assert on body.subject, body.text, body.html, body.links[n] and body.from"
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_to: Option<String>,
    #[schemars(
        description = "Wait for a request to the webhook with this name. Assert on method, path, query, headers and body"
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepSpec {
    pub name: String,
    #[serde(default)]
    pub endpoint_id: Option<Id>,
    #[schemars(description = "Every step has either request or receive")]
    #[serde(default, skip_serializing_if = "RequestTemplate::is_empty")]
    pub request: RequestTemplate,
    #[schemars(
        description = "Variable name to response expression, such as body.id. body.text ~ code: (\\d+) takes the first group of a pattern, and a || b the first that exists"
    )]
    #[serde(default)]
    #[schemars(schema_with = "strings_schema")]
    pub extract: Strings,
    #[serde(default)]
    pub assertions: Vec<AssertionSpec>,
    #[serde(default)]
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub timeout_ms: Option<i64>,
    #[schemars(
        description = "Send the same request this many times at once, to find race conditions. Assertions apply to every reply; use succeeded and statuses for all of them together"
    )]
    #[schemars(range(min = 2, max = 50))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<usize>,
    #[schemars(
        description = "Send the request again until the assertions pass, for at most this long. For work that the API finishes later"
    )]
    #[schemars(range(min = 1, max = 300))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_for_seconds: Option<u32>,
    #[schemars(
        description = "In place of a request, wait for an email or webhook that arrives after the case began and passes every assertion. timeout_ms limits the wait; default 30 seconds"
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receive: Option<ReceiveSpec>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct StepOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_for_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receive: Option<ReceiveSpec>,
}

impl StepOptions {
    pub fn load(stored: &Value) -> StepOptions {
        serde_json::from_value(stored.clone()).unwrap_or_default()
    }

    pub fn stored(&self) -> Value {
        match serde_json::to_value(self) {
            Ok(Value::Object(options)) if !options.is_empty() => options.into(),
            _ => Value::Null,
        }
    }
}

impl StepSpec {
    pub fn options(&self) -> StepOptions {
        StepOptions {
            parallel: self.parallel,
            retry_for_seconds: self.retry_for_seconds,
            receive: self.receive.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TestCaseSpec {
    pub api_id: Id,
    #[schemars(length(min = 1))]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub test_type: TestType,
    #[serde(default = "medium")]
    pub priority: Level,
    #[schemars(
        description = "setup cases run first and share the values they extract with every test; cleanup cases always run last, with all extracted values"
    )]
    #[serde(default = "test")]
    pub phase: Phase,
    #[schemars(length(min = 1))]
    pub steps: Vec<StepSpec>,
}

fn medium() -> Level {
    Level::Medium
}

fn test() -> Phase {
    Phase::Test
}

pub const RETURNED_FIELDS: [&str; 5] = [
    "draft_id",
    "requires_variables",
    "test_case_id",
    "suite_id",
    "is_enabled",
];

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum TestCaseInput {
    Draft(String),
    Spec(Box<TestCaseSpec>),
}

#[derive(Serialize, JsonSchema)]
#[schemars(description = "The fields of `TestCaseSpec` in a result.")]
pub struct TestCaseBody {
    pub api_id: Id,
    pub name: String,
    pub description: Option<String>,
    pub test_type: TestType,
    pub priority: Level,
    pub phase: Phase,
    pub steps: Vec<StepSpec>,
}

impl From<TestCaseSpec> for TestCaseBody {
    fn from(spec: TestCaseSpec) -> Self {
        TestCaseBody {
            api_id: spec.api_id,
            name: spec.name,
            description: spec.description,
            test_type: spec.test_type,
            priority: spec.priority,
            phase: spec.phase,
            steps: spec.steps,
        }
    }
}

#[derive(Serialize, JsonSchema)]
pub struct TestCaseDraft {
    #[serde(flatten)]
    pub case: TestCaseBody,
    pub draft_id: String,
    #[schemars(description = "Variables to set before this can run.")]
    pub requires_variables: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct TestCaseDetails {
    #[serde(flatten)]
    pub case: TestCaseBody,
    pub test_case_id: Id,
    pub suite_id: Id,
    pub is_enabled: bool,
    #[schemars(description = "Variables that neither the case nor the suite's setup provides.")]
    pub requires_variables: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct DraftLine {
    pub draft_id: String,
    pub name: String,
    pub steps: usize,
    #[schemars(description = "Status that the last step expects.")]
    pub expects: String,
    #[schemars(description = "Variables to set before this can run.")]
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub requires_variables: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct GeneratedTests {
    pub api_id: Id,
    #[schemars(description = "Stands for all of these cases in save_test_suite.")]
    pub batch_id: String,
    pub total: usize,
    pub test_cases: Vec<DraftLine>,
    pub notes: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct GeneratedDetails {
    pub total: usize,
    #[schemars(description = "Pass this as offset for the next cases.")]
    pub next_offset: Option<usize>,
    pub test_cases: Vec<TestCaseDraft>,
}

#[derive(Serialize, JsonSchema)]
pub struct TestCaseSummary {
    pub test_case_id: Id,
    pub name: String,
    pub test_type: TestType,
    pub priority: Level,
    pub phase: Phase,
    pub is_enabled: bool,
    pub step_count: usize,
}

#[derive(Serialize, JsonSchema)]
pub struct TestSuiteSummary {
    pub suite_id: Id,
    pub api_id: Id,
    pub name: String,
    pub description: Option<String>,
    pub test_case_count: usize,
    pub step_count: usize,
    pub test_types: IndexMap<TestType, usize>,
    #[schemars(
        description = "Left out of a suite with many cases; list_test_suites with its suite_id shows them."
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_cases: Option<Vec<TestCaseSummary>>,
    #[schemars(
        description = "Variables that enabled cases need and neither they nor setup provide."
    )]
    pub requires_variables: Vec<String>,
    pub baselines: Vec<BaselineSummary>,
    pub created_at: Time,
}
