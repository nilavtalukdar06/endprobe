use rusqlite::{Connection, params};

use super::plan::{RunPlan, plan_run};
use super::results::{case_runs, get_execution};
use super::runner::Target;
use crate::bail;
use crate::compat::quoted;
use crate::db::first;
use crate::error::Result;
use crate::models::{Id, Phase, RunStatus, StepStatus, TestCase, TestSuite};
use crate::services::apis::get_api;
use crate::services::checks::contract::Contract;
use crate::services::environments::{
    ensure_active_environment, get_environment, require_unprotected,
};
use crate::services::suites::get_suite;
use crate::tool_error;

pub struct Run {
    pub target: Target,
    pub plan: RunPlan,
}

fn create(
    db: &Connection,
    suite: &TestSuite,
    cases: &[TestCase],
    environment_id: Option<Id>,
    allow_protected: bool,
) -> Result<Run> {
    let api = get_api(db, suite.api_id)?;
    let environment = match environment_id {
        Some(id) => get_environment(db, &api, id)?,
        None => ensure_active_environment(db, &api)?,
    };
    require_unprotected(&environment, allow_protected)?;
    let execution_id = Id::new();
    db.execute(
        "INSERT INTO test_executions (id, suite_id, environment_id, trigger_source, total_tests)
         VALUES (?, ?, ?, 'mcp', ?)",
        params![execution_id, suite.id, environment.id, cases.len() as i64],
    )?;

    let contract = Contract::load(db, suite.api_id, &environment)?;
    let plan = plan_run(db, suite, cases, contract)?;
    let target = Target {
        execution_id,
        api_id: api.id,
        environment_id: environment.id,
    };
    Ok(Run { target, plan })
}

pub fn plan_suite_run(
    db: &Connection,
    suite_id: Id,
    environment_id: Option<Id>,
    allow_protected: bool,
) -> Result<Run> {
    let suite = get_suite(db, suite_id)?;
    let mut cases = suite.test_cases(db)?;
    cases.retain(|case| case.is_enabled && case.phase == Phase::Test);
    if cases.is_empty() {
        bail!("Suite {} has no enabled test cases", quoted(&suite.name));
    }
    create(db, &suite, &cases, environment_id, allow_protected)
}

pub fn plan_case_run(db: &Connection, test_case_id: Id, allow_protected: bool) -> Result<Run> {
    let case: TestCase = first(db, "WHERE id = ?", [test_case_id])?.ok_or_else(|| {
        tool_error!("No test case with id {test_case_id}; list_test_suites shows the IDs")
    })?;
    create(
        db,
        &get_suite(db, case.suite_id)?,
        &[case],
        None,
        allow_protected,
    )
}

pub fn plan_rerun(db: &Connection, execution_id: Id, allow_protected: bool) -> Result<Run> {
    let execution = get_execution(db, execution_id)?;
    if execution.status.is_active() {
        bail!("That execution is still running; wait for it or stop it");
    }
    let failed: Vec<_> = case_runs(db, &execution)?
        .into_iter()
        .filter(|run| run.case.phase == Phase::Test)
        .filter(|run| {
            run.steps
                .iter()
                .any(|step| step.result.status == StepStatus::Failed)
        })
        .map(|run| run.case)
        .collect();
    if failed.is_empty() && execution.status == RunStatus::Failed {
        bail!("Setup failed, so no test ran; run the suite again");
    }
    if failed.is_empty() {
        bail!("That execution has no failed test cases");
    }
    let suite = get_suite(db, execution.suite_id)?;
    create(
        db,
        &suite,
        &failed,
        Some(execution.environment_id),
        allow_protected,
    )
}
