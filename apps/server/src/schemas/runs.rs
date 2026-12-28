use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::models::{Id, Level, Operator, Phase, RunStatus, StepStatus, TestType, Time};
use crate::services::runs::results::CaseStatus;

#[derive(Serialize, JsonSchema)]
pub struct AssertionFailure {
    pub field: String,
    pub operator: Operator,
    pub expected: Value,
    pub actual: Value,
    pub message: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct StepOutcome {
    pub name: String,
    pub status: StepStatus,
    pub method: Value,
    pub url: Value,
    pub status_code: Option<i64>,
    pub duration_ms: Option<i64>,
    pub error: Option<String>,
    pub failed_assertions: Vec<AssertionFailure>,
    pub request_body: Value,
    #[schemars(description = "Bodies are shown for failed steps only, shortened if long.")]
    pub response_body: Value,
}

#[derive(Serialize, JsonSchema)]
pub struct CaseResult {
    pub test_case_id: Id,
    pub name: String,
    pub test_type: TestType,
    pub priority: Level,
    pub phase: Phase,
    pub status: CaseStatus,
    #[schemars(description = "Empty for passed cases.")]
    pub steps: Vec<StepOutcome>,
}

#[derive(Serialize, JsonSchema)]
pub struct SpecProblem {
    pub endpoint: String,
    pub problem: String,
    #[schemars(description = "In how many steps this was seen.")]
    pub steps: usize,
}

#[derive(Serialize, JsonSchema)]
pub struct TestRunResult {
    pub execution_id: Id,
    pub suite_id: Id,
    pub suite_name: String,
    pub environment: String,
    #[schemars(
        description = "completed means every case ran, whether or not they passed; failed means\na setup case failed or the run itself broke off."
    )]
    pub status: RunStatus,
    #[schemars(description = "Counts here cover tests, not setup and cleanup cases.")]
    pub total: i64,
    pub passed: i64,
    pub failed: i64,
    pub not_run: i64,
    pub started_at: Option<Time>,
    pub completed_at: Option<Time>,
    #[schemars(description = "Passed cases that test_cases leaves out because there are many.")]
    pub passed_not_listed: usize,
    #[schemars(
        description = "Failed cases listed without steps because there are many; analyze_failure and get_failure_details explain them."
    )]
    pub details_left_out: usize,
    #[schemars(
        description = "Where responses differ from the API's document. They do not fail a test; either the API or its document is wrong."
    )]
    pub spec_problems: Vec<SpecProblem>,
    #[schemars(description = "Cases with results so far, failures first.")]
    pub test_cases: Vec<CaseResult>,
}
