use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::execution::{strings_schema, yes};
use super::{Params, Strings};

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebSocketScript {
    #[schemars(description = "Subprotocols to offer the server")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    #[schemars(description = "What to do, in order. The connection is closed at the end")]
    #[serde(default)]
    pub script: Vec<ScriptAction>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    description = "Exactly one of send, send_base64, request, expect, expect_none and expect_close."
)]
pub struct ScriptAction {
    #[schemars(description = "Send a text message: object or array as JSON, string as is")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send: Option<Value>,
    #[schemars(description = "Send a binary message")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_base64: Option<String>,
    #[schemars(
        description = "Send an HTTP request while the connection is open, to cause an event"
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<SideRequest>,
    #[schemars(
        description = "Wait for a message with at least these fields and values, e.g. {\"type\": \"order.paid\"}; {} is any JSON object. A string must equal the whole text. Other messages may arrive first"
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Value>,
    #[schemars(description = "With expect: fail at once if a message like this arrives first")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless: Option<Value>,
    #[schemars(description = "Fail if a message like this arrives within timeout_ms")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_none: Option<Value>,
    #[schemars(description = "true waits for the server to close the connection")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_close: Option<bool>,
    #[schemars(
        description = "How long to wait; default is 10000, or 1000 for expect_none. The whole conversation must fit in the step's own timeout_ms"
    )]
    #[schemars(range(min = 1))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SideRequest {
    pub method: String,
    #[schemars(description = "Path relative to the API's base URL")]
    pub url: String,
    #[serde(default)]
    #[schemars(schema_with = "strings_schema")]
    pub headers: Strings,
    #[serde(default)]
    pub params: Params,
    #[serde(default)]
    pub body: Value,
    #[serde(default = "yes")]
    pub use_auth: bool,
}
