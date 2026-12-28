use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::models::{Id, RunStatus, Time};

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct LoadThresholds {
    #[schemars(description = "Highest acceptable 95th percentile response time")]
    #[schemars(range(min = 0))]
    pub p95_ms: Option<f64>,
    #[schemars(description = "Highest acceptable 99th percentile response time")]
    #[schemars(range(min = 0))]
    pub p99_ms: Option<f64>,
    #[schemars(description = "Highest acceptable share of failed requests, e.g. 0.01 for 1%")]
    #[schemars(range(min = 0, max = 1))]
    pub max_error_rate: Option<f64>,
    #[schemars(range(min = 0))]
    pub min_requests_per_second: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LoadSettings {
    pub virtual_users: usize,
    pub duration_seconds: f64,
    pub ramp_up_seconds: f64,
    pub max_requests_per_second: Option<f64>,
    pub thresholds: LoadThresholds,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Milliseconds, for requests that got a response.")]
pub struct Latency {
    pub average: f64,
    pub min: f64,
    pub p50: f64,
    pub p90: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LoadStep {
    pub name: String,
    pub requests: usize,
    pub failed: usize,
    pub latency_ms: Option<Latency>,
    #[schemars(description = "For a WebSocket step, whose latency_ms is the whole conversation.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websocket: Option<WebSocketLatency>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct WebSocketLatency {
    #[schemars(description = "Time to open a connection.")]
    pub connect_ms: Option<Latency>,
    #[schemars(description = "Time from the last send or request to each expected message.")]
    pub reply_ms: Option<Latency>,
    pub replies: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LoadPoint {
    #[schemars(description = "Start of the interval, in seconds from the start of the test.")]
    pub second: usize,
    pub requests: usize,
    pub failed: usize,
    pub p95_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LoadError {
    pub message: String,
    pub count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ThresholdResult {
    pub name: String,
    pub limit: f64,
    pub actual: Option<f64>,
    pub passed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LoadSummary {
    pub elapsed_seconds: f64,
    pub requests: usize,
    #[schemars(description = "Requests without a response, or with a failed assertion.")]
    pub failed: usize,
    pub error_rate: f64,
    pub requests_per_second: f64,
    #[schemars(description = "Times the whole test case ran through and passed.")]
    pub iterations_passed: usize,
    pub latency_ms: Option<Latency>,
    pub status_counts: IndexMap<String, usize>,
    pub steps: Vec<LoadStep>,
    pub timeline: Vec<LoadPoint>,
    pub top_errors: Vec<LoadError>,
    pub thresholds: Vec<ThresholdResult>,
    pub notes: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct LoadTestResult {
    pub load_test_id: Id,
    pub test_case_id: Id,
    pub test_case: String,
    pub environment: String,
    #[schemars(
        description = "completed means the test ran for its full time, whether or not requests passed."
    )]
    pub status: RunStatus,
    #[schemars(description = "Whether every threshold was met; null without thresholds.")]
    pub passed: Option<bool>,
    #[schemars(description = "Why the test failed to run or ended early.")]
    pub error: Option<String>,
    pub settings: LoadSettings,
    pub started_at: Option<Time>,
    pub completed_at: Option<Time>,
    #[schemars(description = "Set once the test has ended.")]
    pub summary: Option<LoadSummary>,
}

#[derive(Serialize, JsonSchema)]
pub struct LoadTestListItem {
    pub load_test_id: Id,
    pub test_case_id: Id,
    pub test_case: String,
    pub environment: String,
    pub status: RunStatus,
    pub passed: Option<bool>,
    pub virtual_users: usize,
    pub duration_seconds: f64,
    pub requests_per_second: Option<f64>,
    pub error_rate: Option<f64>,
    pub p95_ms: Option<f64>,
    pub started_at: Option<Time>,
}
