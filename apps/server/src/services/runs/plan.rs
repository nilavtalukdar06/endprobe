use rusqlite::Connection;
use serde_json::{Map, Value};

use crate::error::Result;
use crate::models::{Assertion, Id, Phase, TestCase, TestSuite};
use crate::schemas::{StepOptions, StepSpec};
use crate::services::checks::contract::Contract;

pub struct PlannedStep {
    pub id: Id,
    pub request: Value,
    pub extract: Map<String, Value>,
    pub timeout_ms: Option<i64>,
    pub options: StepOptions,
    pub assertions: Vec<Assertion>,
}

impl PlannedStep {
    pub fn from_spec(spec: &StepSpec) -> Result<PlannedStep> {
        let id = Id::new();
        let assertions = spec.assertions.iter().map(|assertion| Assertion {
            id: Id::new(),
            test_step_id: Some(id),
            field: assertion.field.clone(),
            operator: assertion.operator,
            expected_value: assertion.expected.clone(),
        });
        Ok(PlannedStep {
            id,
            request: serde_json::to_value(&spec.request)?,
            extract: spec.extract.clone(),
            timeout_ms: spec.timeout_ms,
            options: spec.options(),
            assertions: assertions.collect(),
        })
    }
}

pub struct PlannedCase {
    pub id: Id,
    pub steps: Vec<PlannedStep>,
}

pub struct RunPlan {
    pub setup: Vec<PlannedCase>,
    pub tests: Vec<PlannedCase>,
    pub cleanup: Vec<PlannedCase>,
    pub contract: Option<Contract>,
}

pub fn plan_run(
    db: &Connection,
    suite: &TestSuite,
    cases: &[TestCase],
    contract: Option<Contract>,
) -> Result<RunPlan> {
    let suite_cases = suite.test_cases(db)?;
    let phase = |phase: Phase| -> Result<Vec<PlannedCase>> {
        let others = suite_cases.iter().filter(|case| {
            case.phase == phase
                && case.is_enabled
                && !cases.iter().any(|chosen| chosen.id == case.id)
        });
        others.map(|case| plan_case(db, case)).collect()
    };
    Ok(RunPlan {
        setup: phase(Phase::Setup)?,
        tests: cases
            .iter()
            .map(|case| plan_case(db, case))
            .collect::<Result<_>>()?,
        cleanup: phase(Phase::Cleanup)?,
        contract,
    })
}

pub fn plan_case(db: &Connection, case: &TestCase) -> Result<PlannedCase> {
    let steps = case.steps(db)?;
    let assertions = case.assertions(db)?;
    let last = steps.last().map(|step| step.id);
    let steps = steps.into_iter().map(|step| PlannedStep {
        assertions: assertions
            .iter()
            .filter(|assertion| assertion.test_step_id.or(last) == Some(step.id))
            .cloned()
            .collect(),
        id: step.id,
        request: step.request_config,
        extract: step
            .extract_variables
            .as_object()
            .cloned()
            .unwrap_or_default(),
        timeout_ms: step.timeout_ms,
        options: StepOptions::load(&step.options),
    });
    Ok(PlannedCase {
        id: case.id,
        steps: steps.collect(),
    })
}
