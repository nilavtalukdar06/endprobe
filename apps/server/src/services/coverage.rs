use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use super::apis::get_api;
use super::checks::contract::{candidate_paths, match_operation};
use super::discovery::require_spec;
use super::generation::context::{load_contexts, spec_base_path};
use super::generation::edge_cases::edge_cases;
use crate::compat::{round1, text};
use crate::db::{first, select};
use crate::error::Result;
use crate::models::{Assertion, Endpoint, Id, Operator, StepStatus, TestCase, TestStep, TestType};
use crate::schemas::{CoverageReport, PartlyTested};

const MAX_LISTED: usize = 100;

#[derive(Default)]
struct Reached {
    cases: usize,
    types: HashSet<TestType>,
    ran: bool,
    failed: bool,
}

fn types_of(
    case: TestType,
    step: &TestStep,
    is_last: bool,
    assertions: &[Assertion],
) -> Vec<TestType> {
    let own = assertions
        .iter()
        .filter(|a| a.test_step_id == Some(step.id));
    let expected: Vec<i64> = own
        .filter(|a| a.field == "status" && matches!(a.operator, Operator::Equals | Operator::In))
        .flat_map(|a| match &a.expected_value {
            Value::Array(values) => values.clone(),
            value => vec![value.clone()],
        })
        .filter_map(|code| code.as_i64())
        .collect();
    let mut types = Vec::new();
    if expected.iter().all(|code| *code < 400) {
        types.push(TestType::HappyPath);
        if is_last {
            types.push(case);
        }
    } else if case == TestType::HappyPath {
        types.push(TestType::EdgeCase);
    } else {
        types.push(case);
    }
    types
}

pub fn test_coverage(db: &Connection, api_id: Id) -> Result<CoverageReport> {
    let contexts = load_contexts(db, api_id)?;
    let document = require_spec(db, api_id)?.spec_document;
    let api = get_api(db, api_id)?;
    let mut bases: Vec<_> = api
        .environments(db)?
        .into_iter()
        .map(|e| e.base_url)
        .collect();
    bases.push(api.base_url);
    let base_path = spec_base_path(&document);
    let operations = contexts.iter().map(|context| &context.operation);

    let mut reached: HashMap<String, Reached> = HashMap::new();
    let mut unknown: Vec<String> = Vec::new();
    let cases: Vec<TestCase> = select(
        db,
        "WHERE suite_id IN (SELECT id FROM test_suites WHERE api_id = ?)
         AND is_enabled AND phase = 'test' ORDER BY rowid",
        [api_id],
    )?;
    for case in cases {
        let mut labels: HashMap<String, Reached> = HashMap::new();
        let assertions = case.assertions(db)?;
        let steps = case.steps(db)?;
        let last = steps.last().map(|step| step.id);
        for step in steps {
            let types = types_of(case.test_type, &step, last == Some(step.id), &assertions);
            let status: Option<StepStatus> = db
                .query_row(
                    "SELECT status FROM step_results WHERE test_step_id = ? AND status != 'skipped'
                     ORDER BY rowid DESC LIMIT 1",
                    [step.id],
                    |row| row.get(0),
                )
                .optional()?;
            let mut note = |label: String| {
                let reached = labels.entry(label).or_default();
                reached.types.extend(types.iter().copied());
                reached.ran |= status.is_some();
                reached.failed |= status == Some(StepStatus::Failed);
            };
            let endpoint: Option<Endpoint> = first(db, "WHERE id = ?", [step.endpoint_id])?;
            let label = endpoint.map(|endpoint| format!("{} {}", endpoint.method, endpoint.path));
            if let Some(label) =
                label.filter(|label| operations.clone().any(|o| o.label() == *label))
            {
                note(label);
                continue;
            }
            let method = text(&step.request_config["method"]).to_uppercase();
            let written = text(&step.request_config["url"]);
            let url = match written.contains("://") {
                true => written.clone(),
                false => format!("/{}", written.trim_start_matches('/')),
            };
            let paths = candidate_paths(&url, &bases, &base_path);
            match match_operation(operations.clone(), &method, &paths) {
                Some(operation) => note(operation.label()),
                None => {
                    let kind = match step.request_config["websocket"].is_null() {
                        true => method.as_str(),
                        false => "WEBSOCKET",
                    };
                    let label = format!("{kind} {written}");
                    if !unknown.contains(&label) {
                        unknown.push(label);
                    }
                }
            }
        }
        for (label, found) in labels {
            let reached = reached.entry(label).or_default();
            reached.cases += 1;
            reached.types.extend(found.types);
            reached.ran |= found.ran;
            reached.failed |= found.failed;
        }
    }

    let mut failing = Vec::new();
    let mut never_run = Vec::new();
    let mut untested = Vec::new();
    let mut partly = Vec::new();
    let mut fully = Vec::new();
    for context in &contexts {
        let label = context.label();
        let Some(reached) = reached.get(&label) else {
            untested.push(label);
            continue;
        };
        if reached.failed {
            failing.push(label.clone());
        }
        if !reached.ran {
            never_run.push(label.clone());
        }
        let applies = |test_type: &TestType| match test_type {
            TestType::HappyPath => true,
            TestType::EdgeCase => !edge_cases(context).is_empty(),
            TestType::Security => context.secured,
        };
        let missing: Vec<_> = TestType::ALL
            .iter()
            .copied()
            .filter(|test_type| !reached.types.contains(test_type) && applies(test_type))
            .collect();
        if missing.is_empty() {
            fully.push(label);
        } else {
            partly.push(PartlyTested {
                endpoint: label,
                test_cases: reached.cases,
                missing_test_types: missing,
            });
        }
    }

    let tested = partly.len() + fully.len();
    let lengths = [
        untested.len(),
        partly.len(),
        fully.len(),
        unknown.len(),
        failing.len(),
        never_run.len(),
    ];
    let not_shown = lengths
        .iter()
        .map(|length| length.saturating_sub(MAX_LISTED))
        .sum();
    untested.truncate(MAX_LISTED);
    partly.truncate(MAX_LISTED);
    fully.truncate(MAX_LISTED);
    unknown.truncate(MAX_LISTED);
    failing.truncate(MAX_LISTED);
    never_run.truncate(MAX_LISTED);
    Ok(CoverageReport {
        api_id,
        endpoints: contexts.len(),
        tested,
        coverage_percent: match contexts.len() {
            0 => 0.0,
            count => round1((100 * tested) as f64 / count as f64),
        },
        untested,
        partly_tested: partly,
        fully_tested: fully,
        not_in_spec: unknown,
        failing,
        never_run,
        not_shown,
    })
}
