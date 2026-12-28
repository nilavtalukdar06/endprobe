use std::fs::OpenOptions;

use rusqlite::params;

use super::plan::{PlannedCase, RunPlan};
use super::step::{record_skipped, run_step};
use crate::db;
use crate::error::Result;
use crate::models::{Id, RunStatus, Time};
use crate::services::background;
use crate::services::checks::contract::Contract;
use crate::services::execution::Variables;
use crate::services::execution::templating::set_built_ins;

#[derive(Clone, Copy)]
pub struct Target {
    pub execution_id: Id,
    pub api_id: Id,
    pub environment_id: Id,
}

pub fn cancel_abandoned_runs() -> Result<()> {
    let path = db::data_dir().join(".server.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    if file.try_lock().is_ok() {
        db::write(|db| {
            for table in ["test_executions", "load_tests"] {
                db.execute(
                    &format!(
                        "UPDATE {table} SET status = 'cancelled', completed_at = ?
                         WHERE status IN ('pending', 'running')"
                    ),
                    [Time::now()],
                )?;
            }
            Ok(())
        })?;
        if cfg!(windows) {
            file.unlock()?;
        }
    }
    file.lock_shared()?;
    std::mem::forget(file);
    Ok(())
}

fn begin(execution_id: Id) -> Result<bool> {
    db::write(|db| {
        let changed = db.execute(
            "UPDATE test_executions SET status = 'running', started_at = ?
             WHERE id = ? AND status = 'pending'",
            params![Time::now(), execution_id],
        )?;
        Ok(changed == 1)
    })
}

fn finish(execution_id: Id, status: RunStatus) -> Result<bool> {
    db::write(|db| {
        let changed = db.execute(
            "UPDATE test_executions SET status = ?, completed_at = ?
             WHERE id = ? AND status IN ('pending', 'running')",
            params![status, Time::now(), execution_id],
        )?;
        Ok(changed == 1)
    })
}

fn is_running(execution_id: Id) -> Result<bool> {
    db::read(|db| {
        let running = db::count(
            db,
            "SELECT count(*) FROM test_executions WHERE id = ? AND status = 'running'",
            [execution_id],
        )?;
        Ok(running == 1)
    })
}

fn count_case(execution_id: Id, passed: bool) -> Result<()> {
    let column = if passed {
        "passed_tests"
    } else {
        "failed_tests"
    };
    db::write(|db| {
        db.execute(
            &format!("UPDATE test_executions SET {column} = {column} + 1 WHERE id = ?"),
            [execution_id],
        )?;
        Ok(())
    })
}

#[derive(PartialEq)]
enum Progress {
    Passed,
    Failed,
    Stopped,
}

fn run_case(
    target: &Target,
    case: &PlannedCase,
    variables: &mut Variables,
    even_if_stopped: bool,
    contract: Option<&Contract>,
) -> Result<Progress> {
    set_built_ins(variables);
    let mut passed = true;
    for step in &case.steps {
        if !even_if_stopped && !is_running(target.execution_id)? {
            return Ok(Progress::Stopped);
        }
        if passed {
            let is_stopped =
                || !even_if_stopped && !is_running(target.execution_id).unwrap_or(true);
            passed = run_step(target, case.id, step, variables, contract, &is_stopped)?;
        } else {
            record_skipped(target, case.id, step)?;
        }
    }
    Ok(if passed {
        Progress::Passed
    } else {
        Progress::Failed
    })
}

#[derive(Default)]
struct Extracted {
    shared: Variables,
    others: Variables,
}

fn run_tests(target: &Target, plan: &RunPlan, extracted: &mut Extracted) -> Result<bool> {
    let contract = plan.contract.as_ref();
    for case in &plan.setup {
        match run_case(target, case, &mut extracted.shared, false, contract)? {
            Progress::Passed => {}
            progress => return Ok(progress == Progress::Stopped),
        }
    }
    for case in &plan.tests {
        let mut variables = extracted.shared.clone();
        let progress = run_case(target, case, &mut variables, false, contract)?;
        variables.retain(|name, _| !name.starts_with('$'));
        extracted.others.extend(variables);
        if progress == Progress::Stopped {
            return Ok(true);
        }
        count_case(target.execution_id, progress == Progress::Passed)?;
    }
    Ok(true)
}

fn run(target: &Target, plan: &RunPlan) -> Result<bool> {
    let mut extracted = Extracted::default();
    let result = run_tests(target, plan, &mut extracted);
    let mut variables = extracted.others;
    variables.extend(extracted.shared);
    for case in &plan.cleanup {
        run_case(
            target,
            case,
            &mut variables.clone(),
            true,
            plan.contract.as_ref(),
        )?;
    }
    result
}

fn execute(target: &Target, plan: &RunPlan) -> Result<()> {
    if begin(target.execution_id)? {
        let ran = run(target, plan)?;
        let status = if ran {
            RunStatus::Completed
        } else {
            RunStatus::Failed
        };
        finish(target.execution_id, status)?;
    }
    Ok(())
}

pub fn start(target: Target, plan: RunPlan, wait_seconds: f64) {
    let id = target.execution_id;
    background::start(
        id,
        "Test execution",
        wait_seconds,
        move || execute(&target, &plan),
        move || finish(id, RunStatus::Failed).map(drop),
    );
}

pub fn stop(execution_id: Id) -> Result<()> {
    if finish(execution_id, RunStatus::Cancelled)? {
        background::wait_for_stop(execution_id);
    }
    Ok(())
}
