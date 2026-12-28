use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::Strings;
use crate::models::{Id, Time};

#[derive(Serialize, JsonSchema)]
#[schemars(
    description = "Whether endprobe serve, which answers for mocks and webhooks, is running."
)]
pub struct Serving {
    pub running: bool,
    #[schemars(description = "Set when it is not running.")]
    pub start_command: Option<String>,
    pub note: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct MockResponseDetail {
    pub method: String,
    pub path: String,
    pub status_code: u16,
    pub headers: Strings,
    #[schemars(description = "null if the documented body for the status is sent.")]
    pub body: Value,
    pub delay_ms: u32,
    #[schemars(description = "Requests it still answers; null for no limit.")]
    pub times_left: Option<i64>,
}

#[derive(Serialize, JsonSchema)]
pub struct MockServerDetail {
    pub mock_id: Id,
    pub api_id: Id,
    pub name: String,
    #[schemars(description = "Use it in place of the real API's base URL.")]
    pub url: String,
    pub stateful: bool,
    pub validate_requests: bool,
    pub require_auth: bool,
    pub responses: Vec<MockResponseDetail>,
    pub serving: Serving,
}

#[derive(Serialize, JsonSchema)]
pub struct WebhookDetail {
    pub webhook_id: Id,
    pub name: String,
    #[schemars(description = "Give this to the sender. Paths below it are received too.")]
    pub url: String,
    pub status_code: u16,
    pub response_body: Value,
    pub received: i64,
    pub serving: Serving,
}

#[derive(Serialize, JsonSchema)]
pub struct ReceivedItem {
    pub request_id: Id,
    pub received_at: Time,
    pub method: String,
    #[schemars(
        description = "The part after the mock's or webhook's URL, or the recipients of an email."
    )]
    pub path: String,
    #[schemars(description = "The status it was answered with.")]
    pub status_code: u16,
    #[schemars(description = "Why a mock refused it.")]
    pub problems: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct ReceivedDetail {
    #[serde(flatten)]
    pub item: ReceivedItem,
    #[schemars(description = "Query parameters, with secrets masked.")]
    pub query: Value,
    #[schemars(description = "Headers, with secrets masked.")]
    pub headers: Value,
    #[schemars(description = "Parsed if it is JSON or a form, with secrets masked.")]
    pub body: Value,
}

#[derive(Serialize, JsonSchema)]
pub struct WaitResult {
    pub matched: bool,
    pub request: Option<ReceivedDetail>,
    #[schemars(description = "Requests that were looked at.")]
    pub received: usize,
    #[schemars(description = "Why the newest request does not match.")]
    pub mismatches: Vec<String>,
    pub serving: Serving,
}

#[derive(Serialize, JsonSchema)]
pub struct EmailResult {
    #[serde(flatten)]
    pub found: WaitResult,
    #[schemars(
        description = "Host and port for the API's SMTP settings; null if emails are not received."
    )]
    pub smtp: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct ReplayResult {
    pub url: String,
    pub status_code: Option<i64>,
    pub duration_ms: Option<i64>,
    pub body: Value,
    pub error: Option<String>,
}
