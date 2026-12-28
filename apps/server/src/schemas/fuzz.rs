use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::models::Id;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum FindingKind {
    ServerError,
    NoResponse,
    AcceptedInvalid,
    ResponseMismatch,
}

#[derive(Serialize, JsonSchema)]
pub struct FuzzFinding {
    pub kind: FindingKind,
    pub summary: String,
    pub status_code: Option<i64>,
    #[schemars(description = "The smallest request found that shows it.")]
    pub request: Value,
    pub response_body: Value,
    #[schemars(description = "Other values for the same field that gave the same result.")]
    pub also_with: Vec<String>,
    #[schemars(description = "Whether it happened again when the request was repeated.")]
    pub reproducible: bool,
    #[schemars(description = "A test for save_test_suite or add_test_cases.")]
    pub draft_id: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct FuzzResult {
    pub endpoint_id: Id,
    pub endpoint: String,
    #[schemars(description = "Pass this again for the same requests.")]
    pub seed: u32,
    pub requests_sent: usize,
    pub statuses: BTreeMap<String, usize>,
    pub findings: Vec<FuzzFinding>,
    #[schemars(description = "Stands for the tests of all findings.")]
    pub batch_id: Option<String>,
    pub notes: Vec<String>,
}
