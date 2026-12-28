mod runner;
mod stats;

use rusqlite::{Connection, params};

use crate::bail;
use crate::compat::quoted;
use crate::db::{self, count, first, select};
use crate::error::Result;
use crate::models::{AsJson, Environment, Id, LoadTest, Phase, RunStatus, Time};
use crate::schemas::{LoadSettings, LoadSummary, LoadTestListItem, LoadTestResult, StepOptions};
use crate::services::apis::get_api;
use crate::services::background;
use crate::services::environments::{
    ensure_active_environment, get_environment, require_unprotected,
};
use crate::services::runs::plan::plan_run;
use crate::services::runs::runner::Target;
use crate::services::suites::{get_case, get_suite};
use crate::tool_error;
use runner::Load;

fn begin(id: Id) -> Result<bool> {
    db::write(|db| {
        let changed = db.execute(
            "UPDATE load_tests SET status = 'running', started_at = ?
             WHERE id = ? AND status = 'pending'",
            params![Time::now(), id],
        )?;
        Ok(changed == 1)
    })
}

fn finish(id: Id, status: RunStatus) -> Result<bool> {
    db::write(|db| {
        let changed = db.execute(
            "UPDATE load_tests SET status = ?, completed_at = ?
             WHERE id = ? AND status IN ('pending', 'running')",
            params![status, Time::now(), id],
        )?;
        Ok(changed == 1)
    })
}

fn is_running(id: Id) -> Result<bool> {
    db::read(|db| {
        let running = count(
            db,
            "SELECT count(*) FROM load_tests WHERE id = ? AND status = 'running'",
            [id],
        )?;
        Ok(running == 1)
    })
}

fn save(id: Id, summary: Option<&LoadSummary>, problem: Option<&str>) -> Result<()> {
    let summary = serde_json::to_value(summary)?;
    db::write(|db| {
        db.execute(
            "UPDATE load_tests SET summary = ?, error_message = ? WHERE id = ?",
            params![AsJson(&summary), problem, id],
        )?;
        Ok(())
    })
}

fn plan(
    db: &Connection,
    test_case_id: Id,
    environment_id: Option<Id>,
    settings: LoadSettings,
    allow_protected: bool,
) -> Result<Load> {
    if settings.ramp_up_seconds >= settings.duration_seconds {
        bail!("ramp_up_seconds is part of duration_seconds, so it must be shorter");
    }
    if settings
        .max_requests_per_second
        .is_some_and(|rate| rate <= 0.0)
    {
        bail!("max_requests_per_second must be greater than 0");
    }
    let case = get_case(db, test_case_id)?;
    if case.phase != Phase::Test {
        bail!("Choose a case of phase test; setup and cleanup cases run once around it");
    }
    let active = count(
        db,
        "SELECT count(*) FROM load_tests WHERE status IN ('pending', 'running')",
        [],
    )?;
    if active > 0 {
        bail!("Another load test is running; wait for it or stop it with stop_load_test");
    }
    let suite = get_suite(db, case.suite_id)?;
    let api = get_api(db, suite.api_id)?;
    let environment = match environment_id {
        Some(id) => get_environment(db, &api, id)?,
        None => ensure_active_environment(db, &api)?,
    };
    require_unprotected(&environment, allow_protected)?;
    let id = Id::new();
    db.execute(
        "INSERT INTO load_tests
         (id, suite_id, test_case_id, environment_id, settings, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![
            id,
            suite.id,
            case.id,
            environment.id,
            AsJson(&serde_json::to_value(&settings)?),
            Time::now(),
        ],
    )?;
    let steps = case.steps(db)?;
    for step in &steps {
        let options = StepOptions::load(&step.options);
        if options.receive.is_some() || options.retry_for_seconds.is_some() {
            bail!(
                "Step {} waits for something, so the case cannot be used in a load test",
                quoted(&step.name)
            );
        }
    }
    Ok(Load {
        id,
        target: Target {
            execution_id: id,
            api_id: api.id,
            environment_id: environment.id,
        },
        step_names: steps.into_iter().map(|step| step.name).collect(),
        plan: plan_run(db, &suite, &[case], None)?,
        settings,
    })
}

pub fn start(
    test_case_id: Id,
    environment_id: Option<Id>,
    settings: LoadSettings,
    wait_seconds: f64,
    allow_protected: bool,
) -> Result<LoadTestResult> {
    let load = db::write(|db| plan(db, test_case_id, environment_id, settings, allow_protected))?;
    let id = load.id;
    let work = move || {
        if begin(id)? {
            runner::run(&load)?;
        }
        Ok(())
    };
    let mark_failed = move || finish(id, RunStatus::Failed).map(drop);
    background::start(id, "Load test", wait_seconds, work, mark_failed);
    db::read(|db| describe(db, id))
}

pub fn stop(id: Id) -> Result<LoadTestResult> {
    db::read(|db| get(db, id))?;
    if finish(id, RunStatus::Cancelled)? {
        background::wait_for_stop(id);
    }
    db::read(|db| describe(db, id))
}

fn get(db: &Connection, id: Id) -> Result<LoadTest> {
    first(db, "WHERE id = ?", [id])?
        .ok_or_else(|| tool_error!("No load test with id {id}; list_load_tests shows the IDs"))
}

fn verdict(summary: Option<&LoadSummary>) -> Option<bool> {
    let thresholds = &summary?.thresholds;
    (!thresholds.is_empty()).then(|| thresholds.iter().all(|threshold| threshold.passed))
}

pub fn describe(db: &Connection, id: Id) -> Result<LoadTestResult> {
    let test = get(db, id)?;
    let summary: Option<LoadSummary> = serde_json::from_value(test.summary)?;
    let environment: Option<Environment> = first(db, "WHERE id = ?", [test.environment_id])?;
    Ok(LoadTestResult {
        load_test_id: test.id,
        test_case_id: test.test_case_id,
        test_case: get_case(db, test.test_case_id)?.name,
        environment: environment.map(|found| found.name).unwrap_or_default(),
        status: test.status,
        passed: verdict(summary.as_ref()),
        error: test.error_message,
        settings: serde_json::from_value(test.settings)?,
        started_at: test.started_at,
        completed_at: test.completed_at,
        summary,
    })
}

pub fn list(
    db: &Connection,
    api_id: Id,
    test_case_id: Option<Id>,
    limit: i64,
) -> Result<Vec<LoadTestListItem>> {
    get_api(db, api_id)?;
    let tests: Vec<LoadTest> = select(
        db,
        "WHERE suite_id IN (SELECT id FROM test_suites WHERE api_id = ?1)
         AND (?2 IS NULL OR test_case_id = ?2) ORDER BY created_at DESC LIMIT ?3",
        params![api_id, test_case_id, limit],
    )?;
    let items = tests.into_iter().map(|test| {
        let full = describe(db, test.id)?;
        let summary = full.summary.as_ref();
        Ok(LoadTestListItem {
            load_test_id: full.load_test_id,
            test_case_id: full.test_case_id,
            status: full.status,
            passed: full.passed,
            virtual_users: full.settings.virtual_users,
            duration_seconds: full.settings.duration_seconds,
            requests_per_second: summary.map(|summary| summary.requests_per_second),
            error_rate: summary.map(|summary| summary.error_rate),
            p95_ms: summary.and_then(|summary| Some(summary.latency_ms.as_ref()?.p95)),
            started_at: full.started_at,
            test_case: full.test_case,
            environment: full.environment,
        })
    });
    items.collect()
}
