use std::collections::{HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard};

use super::builder::variable_name;
use crate::bail;
use crate::compat::{quoted, text};
use crate::error::Result;
use crate::models::{Id, Operator};
use crate::schemas::{
    DraftLine, GeneratedDetails, GeneratedTests, StepSpec, TestCaseDraft, TestCaseSpec,
};
use crate::services::execution::templating::PLACEHOLDER;

const MAX_DRAFTS: usize = 5000;
pub const MAX_LINES: usize = 200;

struct Draft {
    id: String,
    batch_id: String,
    case: TestCaseSpec,
}

static DRAFTS: Mutex<VecDeque<Draft>> = Mutex::new(VecDeque::new());

fn drafts() -> MutexGuard<'static, VecDeque<Draft>> {
    DRAFTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn required_variables(steps: &[StepSpec]) -> Vec<String> {
    let mut provided = HashSet::new();
    let mut required = Vec::new();
    let note = |name: &str, provided: &HashSet<String>, required: &mut Vec<String>| {
        if !provided.contains(name) && !required.iter().any(|known| known == name) {
            required.push(name.to_string());
        }
    };
    for step in steps {
        let request = serde_json::to_string(&(&step.request, &step.receive)).unwrap_or_default();
        for found in PLACEHOLDER.captures_iter(&request) {
            note(&found[1], &provided, &mut required);
        }
        let expected = step.assertions.iter().map(|check| &check.expected);
        for expected in expected.filter_map(|expected| serde_json::to_string(expected).ok()) {
            for found in PLACEHOLDER.captures_iter(&expected) {
                note(&found[1], &provided, &mut required);
            }
        }
        provided.extend(step.extract.keys().map(|name| variable_name(name)));
    }
    required
}

fn new_id(kind: &str) -> String {
    format!("{kind}-{}", &Id::new().to_string()[..8])
}

fn expectation(case: &TestCaseSpec) -> String {
    let checks = case.steps.last().map(|step| &step.assertions);
    let status = checks
        .into_iter()
        .flatten()
        .find(|check| check.field == "status");
    let Some(status) = status else {
        return "below 400".into();
    };
    let codes = match status.expected.as_array() {
        Some(codes) => codes.iter().map(text).collect::<Vec<_>>().join(", "),
        None => text(&status.expected),
    };
    match status.operator {
        Operator::Equals | Operator::In => codes,
        other => format!("{other} {codes}"),
    }
}

pub fn remember(api_id: Id, cases: Vec<TestCaseSpec>, mut notes: Vec<String>) -> GeneratedTests {
    let batch_id = new_id("batch");
    let total = cases.len();
    let mut drafts = drafts();
    let mut lines = Vec::new();
    for case in cases {
        let id = new_id("draft");
        if lines.len() < MAX_LINES {
            lines.push(DraftLine {
                draft_id: id.clone(),
                name: case.name.clone(),
                steps: case.steps.len(),
                expects: expectation(&case),
                requires_variables: required_variables(&case.steps),
            });
        }
        drafts.push_back(Draft {
            id,
            batch_id: batch_id.clone(),
            case,
        });
    }
    while drafts.len() > MAX_DRAFTS {
        drafts.pop_front();
    }
    if total > MAX_LINES {
        notes.push(format!(
            "Listed {MAX_LINES} of {total} cases; get_generated_tests shows the rest, and saving \
             the batch_id saves them all"
        ));
    }
    GeneratedTests {
        api_id,
        batch_id,
        total,
        test_cases: lines,
        notes,
    }
}

pub fn recall(id: &str) -> Result<Vec<(String, TestCaseSpec)>> {
    let drafts = drafts();
    let found = drafts
        .iter()
        .filter(|draft| draft.id == id || draft.batch_id == id);
    let found: Vec<_> = found
        .map(|draft| (draft.id.clone(), draft.case.clone()))
        .collect();
    if found.is_empty() {
        bail!(
            "Unknown draft {}; generate the test cases again",
            quoted(id)
        );
    }
    Ok(found)
}

pub fn details(ids: &[String], offset: usize, limit: usize) -> Result<GeneratedDetails> {
    let mut found = Vec::new();
    for id in ids {
        found.extend(recall(id)?);
    }
    let total = found.len();
    let shown = found.into_iter().skip(offset).take(limit);
    let test_cases: Vec<_> = shown
        .map(|(draft_id, case)| TestCaseDraft {
            requires_variables: required_variables(&case.steps),
            case: case.into(),
            draft_id,
        })
        .collect();
    let end = offset + test_cases.len();
    Ok(GeneratedDetails {
        total,
        next_offset: (end < total).then_some(end),
        test_cases,
    })
}
