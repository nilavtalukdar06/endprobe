use std::cmp::Reverse;
use std::collections::HashMap;

use indexmap::IndexMap;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::compat::{shorten, text};
use crate::db::{first, select};
use crate::error::{Error, Result};
use crate::models::{
    Environment, Id, Json, Operator, RunStatus, StepResult, StepStatus, TestCase, TestExecution,
    TestStep,
};
use crate::schemas::{AssertionFailure, CaseResult, SpecProblem, StepOutcome, TestRunResult};
use crate::services::suites::get_suite;
use crate::tool_error;

const BODY_PREVIEW: usize = 500;
const MAX_PASSED: usize = 20;
const MAX_DETAILED: usize = 25;
const MAX_SPEC_PROBLEMS: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[schemars(description = "How a test case did in one execution.")]
#[serde(rename_all = "snake_case")]
pub enum CaseStatus {
    Passed,
    Failed,
    #[schemars(description = "Not all of its steps have run.")]
    Incomplete,
}

impl CaseStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CaseStatus::Passed => "passed",
            CaseStatus::Failed => "failed",
            CaseStatus::Incomplete => "incomplete",
        }
    }
}

pub struct Check {
    pub field: String,
    pub operator: Operator,
    pub passed: bool,
    pub expected: Value,
    pub actual: Value,
    pub message: Option<String>,
}

pub struct StepRun {
    pub result: StepResult,
    pub step: TestStep,
    pub checks: Vec<Check>,
}

impl StepRun {
    pub fn failed_checks(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|check| !check.passed)
    }

    pub fn response_body(&self) -> Value {
        self.result
            .response_data
            .get("body")
            .cloned()
            .unwrap_or_default()
    }
}

pub struct CaseRun {
    pub case: TestCase,
    pub status: CaseStatus,
    pub steps: Vec<StepRun>,
}

impl CaseRun {
    pub fn failure(&self) -> Option<&StepRun> {
        self.steps
            .iter()
            .find(|step| step.result.status == StepStatus::Failed)
    }

    pub fn duration_ms(&self) -> i64 {
        self.steps
            .iter()
            .filter_map(|step| step.result.duration_ms)
            .sum()
    }
}

pub fn get_execution(db: &Connection, execution_id: Id) -> Result<TestExecution> {
    first(db, "WHERE id = ?", [execution_id])?
        .ok_or_else(|| tool_error!("No test execution with id {execution_id}"))
}

pub fn environment_of(db: &Connection, execution: &TestExecution) -> Result<Environment> {
    first(db, "WHERE id = ?", [execution.environment_id])?
        .ok_or_else(|| Error::Internal("an execution has no environment".into()))
}

pub fn case_runs(db: &Connection, execution: &TestExecution) -> Result<Vec<CaseRun>> {
    let mut checks = checks(db, execution.id)?;
    let results: Vec<StepResult> =
        select(db, "WHERE execution_id = ? ORDER BY rowid", [execution.id])?;
    let mut grouped: IndexMap<Id, Vec<StepResult>> = IndexMap::new();
    for result in results {
        grouped.entry(result.test_case_id).or_default().push(result);
    }

    let missing = || Error::Internal("a result has no test case or step".into());
    let mut runs = Vec::new();
    for (case_id, results) in grouped {
        let case: TestCase = first(db, "WHERE id = ?", [case_id])?.ok_or_else(missing)?;
        let all_steps = case.steps(db)?;
        let mut steps = Vec::new();
        for result in results {
            let step = all_steps.iter().find(|step| step.id == result.test_step_id);
            steps.push(StepRun {
                step: step.ok_or_else(missing)?.clone(),
                checks: checks.remove(&result.id).unwrap_or_default(),
                result,
            });
        }
        steps.sort_by_key(|step| step.step.step_order);

        let complete = execution.status == RunStatus::Completed || steps.len() >= all_steps.len();
        let status = if steps
            .iter()
            .any(|step| step.result.status == StepStatus::Failed)
        {
            CaseStatus::Failed
        } else if complete {
            CaseStatus::Passed
        } else {
            CaseStatus::Incomplete
        };
        runs.push(CaseRun {
            case,
            status,
            steps,
        });
    }
    runs.sort_by_key(|run| (run.case.phase, run.case.execution_order));
    Ok(runs)
}

fn checks(db: &Connection, execution_id: Id) -> Result<HashMap<Id, Vec<Check>>> {
    let mut statement = db.prepare_cached(
        "SELECT r.step_result_id, a.field, a.operator, r.status, r.expected_value, r.actual_value,
                r.error_message
         FROM assertion_results r
         JOIN assertions a ON a.id = r.assertion_id
         JOIN step_results s ON s.id = r.step_result_id
         WHERE s.execution_id = ? ORDER BY r.rowid",
    )?;
    let rows = statement.query_map([execution_id], |row| {
        let status: StepStatus = row.get(3)?;
        let check = Check {
            field: row.get(1)?,
            operator: row.get(2)?,
            passed: status == StepStatus::Passed,
            expected: row.get::<_, Json>(4)?.0,
            actual: row.get::<_, Json>(5)?.0,
            message: row.get(6)?,
        };
        Ok((row.get(0)?, check))
    })?;
    let mut checks: HashMap<Id, Vec<Check>> = HashMap::new();
    for row in rows {
        let (step_result_id, check) = row?;
        checks.entry(step_result_id).or_default().push(check);
    }
    Ok(checks)
}

pub fn describe_run(db: &Connection, execution_id: Id, all_cases: bool) -> Result<TestRunResult> {
    let execution = get_execution(db, execution_id)?;
    let mut runs = case_runs(db, &execution)?;
    runs.sort_by_key(|run| run.status == CaseStatus::Passed);
    let passed = runs
        .iter()
        .filter(|run| run.status == CaseStatus::Passed)
        .count();
    let passed_not_listed = match passed > MAX_PASSED && !all_cases {
        true => passed,
        false => 0,
    };
    let spec_problems = spec_problems(&runs);
    runs.truncate(runs.len() - passed_not_listed);
    let details_left_out = (runs.len() - (passed - passed_not_listed)).saturating_sub(MAX_DETAILED);
    Ok(TestRunResult {
        execution_id: execution.id,
        suite_id: execution.suite_id,
        suite_name: get_suite(db, execution.suite_id)?.name,
        environment: environment_of(db, &execution)?.name,
        status: execution.status,
        total: execution.total_tests,
        passed: execution.passed_tests,
        failed: execution.failed_tests,
        not_run: execution.total_tests - execution.passed_tests - execution.failed_tests,
        started_at: execution.started_at,
        completed_at: execution.completed_at,
        passed_not_listed,
        details_left_out,
        spec_problems,
        test_cases: runs
            .into_iter()
            .enumerate()
            .map(|(index, run)| CaseResult {
                test_case_id: run.case.id,
                name: run.case.name,
                test_type: run.case.test_type,
                priority: run.case.priority,
                phase: run.case.phase,
                status: run.status,
                steps: match run.status {
                    _ if index >= MAX_DETAILED => Vec::new(),
                    CaseStatus::Passed => Vec::new(),
                    _ => run.steps.into_iter().map(describe_step).collect(),
                },
            })
            .collect(),
    })
}

fn spec_problems(runs: &[CaseRun]) -> Vec<SpecProblem> {
    let mut found: IndexMap<(String, String), usize> = IndexMap::new();
    let steps = runs.iter().flat_map(|run| &run.steps);
    for problem in steps.filter_map(|step| step.result.spec_problems.as_array()) {
        for problem in problem {
            let key = (text(&problem["endpoint"]), text(&problem["problem"]));
            *found.entry(key).or_default() += 1;
        }
    }
    let mut found: Vec<_> = found
        .into_iter()
        .map(|((endpoint, problem), steps)| SpecProblem {
            endpoint,
            problem,
            steps,
        })
        .collect();
    found.sort_by_key(|found| Reverse(found.steps));
    found.truncate(MAX_SPEC_PROBLEMS);
    found
}

fn describe_step(run: StepRun) -> StepOutcome {
    let response_body = run.response_body();
    let StepRun {
        result,
        step,
        checks,
    } = run;
    let field = |name: &str| result.request_data.get(name).cloned().unwrap_or_default();
    let preview = |body: Value| match result.status {
        StepStatus::Failed => shorten(body, BODY_PREVIEW),
        _ => Value::Null,
    };
    StepOutcome {
        name: step.name,
        status: result.status,
        method: field("method"),
        url: field("url"),
        status_code: result.actual_status_code,
        duration_ms: result.duration_ms,
        failed_assertions: checks
            .into_iter()
            .filter(|check| !check.passed)
            .map(|check| AssertionFailure {
                field: check.field,
                operator: check.operator,
                expected: check.expected,
                actual: check.actual,
                message: check.message,
            })
            .collect(),
        request_body: preview(field("body")),
        response_body: preview(response_body),
        error: result.error_message,
    }
}
