use serde_json::{Map, Value};

use super::registry::{Arguments, Registry};
use super::{adds, destroys, read_only, sends};
use crate::bail;
use crate::db::{read, write};
use crate::error::Result;
use crate::models::{Id, Level, Phase, TestType};
use crate::schemas::{GeneratedTests, RETURNED_FIELDS, StepSpec, TestCaseInput, TestCaseSpec};
use crate::services::apis::get_api;
use crate::services::execution::auth::list_profiles;
use crate::services::fuzz::{FuzzSettings, fuzz};
use crate::services::generation::behavior::behavior_cases;
use crate::services::generation::builder::{build_baseline, happy_path_cases, is_sign_out};
use crate::services::generation::context::{
    EndpointContext, load_context, load_contexts, select_contexts,
};
use crate::services::generation::creators::{is_creatable, with_records};
use crate::services::generation::drafts::{details, recall, remember, required_variables};
use crate::services::generation::edge_cases::edge_cases;
use crate::services::generation::security_tests::security_cases;
use crate::services::generation::workflows::build_workflow;
use crate::services::suites::CaseChanges;
use crate::services::{coverage, suites};

arguments! {
    struct GenerateCases {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "Endpoint IDs or \"METHOD /path\" strings")]
        #[schemars(length(min = 1))]
        endpoints: Vec<String>,
        #[schemars(length(min = 1))]
        test_types: Vec<TestType>,
    }

    struct OneEndpoint {
        #[schemars(description = "Endpoint ID from list_endpoints or inspect_endpoint")]
        endpoint_id: Id,
    }

    struct GenerateWorkflow {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "Steps in order, e.g. 'log in, then create an order, then get the order'. Use 'METHOD /path' in a step for an exact endpoint.")]
        workflow_description: String,
    }

    struct GenerateBehavior {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "Endpoint IDs or \"METHOD /path\" strings; leave out for the whole API")]
        #[serde(default)]
        endpoints: Vec<String>,
    }

    struct FuzzEndpoint {
        #[schemars(description = "Endpoint ID from list_endpoints or inspect_endpoint")]
        endpoint_id: Id,
        #[schemars(description = "Environment to run against; default is the active one")]
        environment_id: Option<Id>,
        #[serde(default = "three_hundred")]
        #[schemars(range(min = 10, max = 2000))]
        requests: usize,
        #[schemars(description = "Seed of an earlier result, to send the same requests again")]
        seed: Option<u32>,
        #[serde(default = "half_minute")]
        #[schemars(range(min = 1, max = 240))]
        max_seconds: f64,
        #[schemars(description = "Needed for a protected environment. Ask the user first")]
        #[serde(default)]
        allow_protected: bool,
    }

    struct OneApi {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
    }

    struct ShowGenerated {
        #[schemars(description = "batch_id or draft_id strings")]
        #[schemars(length(min = 1))]
        ids: Vec<String>,
        #[serde(default)]
        offset: usize,
        #[serde(default = "ten")]
        #[schemars(range(min = 1, max = 100))]
        limit: usize,
    }

    struct ListSuites {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "Only this suite, with all of its test cases")]
        suite_id: Option<Id>,
    }

    struct OneCase {
        #[schemars(description = "Test case ID from list_test_suites")]
        test_case_id: Id,
    }

    struct UpdateCase {
        #[schemars(description = "Test case ID from list_test_suites")]
        test_case_id: Id,
        name: Option<String>,
        description: Option<String>,
        test_type: Option<TestType>,
        priority: Option<Level>,
        phase: Option<Phase>,
        #[schemars(description = "False leaves the case out of suite runs")]
        is_enabled: Option<bool>,
        #[schemars(description = "Replaces all steps; start from those get_test_case returns")]
        #[schemars(length(min = 1))]
        steps: Option<Vec<StepSpec>>,
    }

    struct OneSuite {
        #[schemars(description = "Suite ID from list_test_suites")]
        suite_id: Id,
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SaveSuite {
    #[schemars(description = "Suite name, unique for the API")]
    name: String,
    #[schemars(
        description = "batch_id or draft_id strings of generated cases, or full test cases"
    )]
    #[schemars(length(min = 1))]
    test_cases: Vec<TestCaseInput>,
    #[schemars(description = "draft_id strings to leave out of a batch")]
    #[serde(default)]
    exclude: Vec<String>,
}

impl Arguments for SaveSuite {
    fn prepare(arguments: &mut Map<String, Value>) {
        drop_returned_fields(arguments);
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AddCases {
    #[schemars(description = "Suite ID from list_test_suites")]
    suite_id: Id,
    #[schemars(
        description = "batch_id or draft_id strings of generated cases, or full test cases"
    )]
    #[schemars(length(min = 1))]
    test_cases: Vec<TestCaseInput>,
    #[schemars(description = "draft_id strings to leave out of a batch")]
    #[serde(default)]
    exclude: Vec<String>,
}

impl Arguments for AddCases {
    fn prepare(arguments: &mut Map<String, Value>) {
        drop_returned_fields(arguments);
    }
}

fn drop_returned_fields(arguments: &mut Map<String, Value>) {
    let cases = arguments
        .get_mut("test_cases")
        .and_then(Value::as_array_mut);
    for case in cases.into_iter().flatten().filter_map(Value::as_object_mut) {
        case.retain(|field, _| !RETURNED_FIELDS.contains(&field.as_str()));
    }
}

fn three_hundred() -> usize {
    300
}

fn half_minute() -> f64 {
    30.0
}

fn ten() -> usize {
    10
}

fn resolve(cases: Vec<TestCaseInput>, exclude: &[String]) -> Result<Vec<TestCaseSpec>> {
    let mut resolved = Vec::new();
    for case in cases {
        match case {
            TestCaseInput::Draft(id) => {
                let drafts = recall(&id)?.into_iter();
                let kept = drafts.filter(|(draft_id, _)| !exclude.contains(draft_id));
                resolved.extend(kept.map(|(_, case)| case));
            }
            TestCaseInput::Spec(spec) => resolved.push(*spec),
        }
    }
    if resolved.is_empty() {
        bail!("Nothing is left to save after exclude");
    }
    Ok(resolved)
}

fn sign_out_case(
    target: &EndpointContext,
    all: &[EndpointContext],
    notes: &mut Vec<String>,
) -> Result<TestCaseSpec> {
    let mut case = happy_path_cases(target).remove(0);
    match all
        .iter()
        .find(|context| build_baseline(context).is_login())
    {
        Some(login) => {
            let steps = format!("{}\n{}", login.label(), target.label());
            case.steps = build_workflow(&steps, all)?.0.steps;
        }
        None => notes.push(format!(
            "{} ends the session of the configured login; run it last, or sign in first",
            target.label()
        )),
    }
    Ok(case)
}

fn generate(
    all: &[EndpointContext],
    targets: &[&EndpointContext],
    test_types: &[TestType],
) -> Result<GeneratedTests> {
    let mut cases = Vec::new();
    let mut notes = Vec::new();
    for (index, test_type) in test_types.iter().enumerate() {
        if test_types[..index].contains(test_type) {
            continue;
        }
        for target in targets {
            let made = match test_type {
                TestType::HappyPath if is_sign_out(target) => {
                    vec![sign_out_case(target, all, &mut notes)?]
                }
                TestType::HappyPath => happy_path_cases(target),
                TestType::EdgeCase => edge_cases(target),
                TestType::Security => security_cases(target, is_creatable(target, all)),
            };
            cases.extend(made.into_iter().map(|case| with_records(case, target, all)));
        }
    }
    if test_types.contains(&TestType::Security) {
        let owned = |target: &&&EndpointContext| target.secured && is_creatable(target, all);
        if targets.iter().any(|target| owned(&target)) {
            notes.push(
                "Whether one user can reach another user's records is not tested here; \
                 generate_behavior_tests covers it"
                    .into(),
            );
        }
        let public: Vec<_> = targets
            .iter()
            .filter(|target| !target.secured)
            .map(|target| target.label())
            .collect();
        if !public.is_empty() {
            notes.push(format!(
                "No security tests for {}: the spec declares no authentication there",
                public.join(", ")
            ));
        }
    }
    let ends_something = |case: &TestCaseSpec| {
        let last = case.steps.last().and_then(|step| step.endpoint_id);
        let target = targets.iter().find(|t| Some(t.endpoint_id) == last);
        target.is_some_and(|t| t.operation.method == "DELETE" || is_sign_out(t))
    };
    cases.sort_by_key(|case| {
        let is_shared = case.steps.len() == 1 || !required_variables(&case.steps).is_empty();
        case.test_type == TestType::HappyPath && is_shared && ends_something(case)
    });
    Ok(remember(targets[0].api_id, cases, notes))
}

fn generate_for_one(
    db: &rusqlite::Connection,
    endpoint_id: Id,
    test_type: TestType,
) -> Result<GeneratedTests> {
    let target = load_context(db, endpoint_id)?;
    let all = load_contexts(db, target.api_id)?;
    generate(&all, &[&target], &[test_type])
}

pub fn register(tools: &mut Registry) {
    tools.tool(
        "generate_test_cases",
        "Generate test cases for endpoints, one line each. Cases create the records they need. \
         Nothing is saved or sent; get_generated_tests shows full cases, and save_test_suite takes \
         the batch_id.",
        read_only(),
        |GenerateCases {
             api_id,
             endpoints,
             test_types,
         }| {
            read(|db| {
                let targets = select_contexts(load_contexts(db, api_id)?, &endpoints)?;
                let all = load_contexts(db, api_id)?;
                generate(&all, &targets.iter().collect::<Vec<_>>(), &test_types)
            })
        },
    );
    tools.tool(
        "generate_edge_cases",
        "Generate boundary and invalid-input test cases for one endpoint.",
        read_only(),
        |OneEndpoint { endpoint_id }| {
            read(|db| generate_for_one(db, endpoint_id, TestType::EdgeCase))
        },
    );
    tools.tool(
        "generate_security_tests",
        "Generate authentication and authorization test cases for one endpoint.",
        read_only(),
        |OneEndpoint { endpoint_id }| {
            read(|db| generate_for_one(db, endpoint_id, TestType::Security))
        },
    );
    tools.tool(
        "generate_workflow_tests",
        "Generate a multi-endpoint test that passes IDs and tokens between steps. Matching is by \
         keywords, so check the chosen endpoints.",
        read_only(),
        |GenerateWorkflow {
             api_id,
             workflow_description,
         }| {
            read(|db| {
                let contexts = load_contexts(db, api_id)?;
                let (case, notes) = build_workflow(&workflow_description, &contexts)?;
                Ok(remember(api_id, vec![case], notes))
            })
        },
    );
    tools.tool(
        "generate_behavior_tests",
        "Generate tests of how endpoints work together: changes are saved and deletions happen, \
         duplicates are refused even when sent at the same moment, one account cannot reach \
         another's records, sign-up gives no admin rights, tokens end with sign-out, and no \
         response holds a password. These find bugs that single requests do not.",
        read_only(),
        |GenerateBehavior { api_id, endpoints }| {
            read(|db| {
                let all = load_contexts(db, api_id)?;
                let wanted: Vec<_> = select_contexts(load_contexts(db, api_id)?, &endpoints)?
                    .iter()
                    .map(|context| context.endpoint_id)
                    .collect();
                let environment = get_api(db, api_id)?.active_environment(db)?;
                let logins = match environment {
                    Some(environment) => list_profiles(db, environment.id)?,
                    None => Vec::new(),
                };
                let logins: Vec<_> = logins.into_iter().map(|login| login.name).collect();
                let (cases, mut notes) = behavior_cases(&all, &wanted, &logins);
                if cases.is_empty() {
                    notes.push("Found no endpoints that create, change or delete records".into());
                }
                Ok(remember(api_id, cases, notes))
            })
        },
    );
    tools.tool(
        "fuzz_endpoint",
        "Send hundreds of odd and random requests to one endpoint, and return only the distinct \
         problems: crashes, missing responses, invalid input that is accepted, and responses that \
         differ from the document. Each comes with the smallest request that shows it and a \
         draft_id to save as a test. Valid requests may create records.",
        sends(),
        |FuzzEndpoint {
             endpoint_id,
             environment_id,
             requests,
             seed,
             max_seconds,
             allow_protected,
         }| {
            fuzz(&FuzzSettings {
                endpoint_id,
                environment_id,
                requests,
                seed,
                max_seconds,
                allow_protected,
            })
        },
    );
    tools.tool(
        "get_generated_tests",
        "Show generated cases that are not saved yet in full: requests, assertions and extractions.",
        read_only(),
        |ShowGenerated { ids, offset, limit }| details(&ids, offset, limit),
    );
    tools.tool(
        "save_test_suite",
        "Save test cases as a suite. All must belong to one API.",
        adds(),
        |SaveSuite {
             name,
             test_cases,
             exclude,
         }| {
            let cases = resolve(test_cases, &exclude)?;
            write(|db| suites::save_test_suite(db, &name, &cases))
        },
    );
    tools.list_tool(
        "list_test_suites",
        "List an API's saved test suites.",
        read_only(),
        |ListSuites { api_id, suite_id }| read(|db| suites::list_test_suites(db, api_id, suite_id)),
    );
    tools.tool(
        "add_test_cases",
        "Add test cases to the end of an existing suite.",
        adds(),
        |AddCases {
             suite_id,
             test_cases,
             exclude,
         }| {
            let cases = resolve(test_cases, &exclude)?;
            write(|db| suites::add_test_cases(db, suite_id, &cases))
        },
    );
    tools.tool(
        "get_test_case",
        "Get a saved test case with its requests, assertions and extractions.",
        read_only(),
        |OneCase { test_case_id }| {
            read(|db| suites::describe_case(db, suites::get_case(db, test_case_id)?))
        },
    );
    tools.tool(
        "update_test_case",
        "Change a saved test case. Omitted fields stay as they are. Past results of removed steps \
         and assertions are deleted.",
        destroys().idempotent(true),
        |UpdateCase {
             test_case_id,
             name,
             description,
             test_type,
             priority,
             phase,
             is_enabled,
             steps,
         }| {
            let changes = CaseChanges {
                name,
                description,
                test_type,
                priority,
                phase,
                is_enabled,
                steps,
            };
            write(|db| suites::update_test_case(db, test_case_id, changes))
        },
    );
    tools.tool(
        "delete_test_case",
        "Permanently delete one test case with its past results. To only leave it out of runs, set \
         is_enabled to false with update_test_case.",
        destroys(),
        |OneCase { test_case_id }| write(|db| suites::delete_test_case(db, test_case_id)),
    );
    tools.tool(
        "delete_test_suite",
        "Permanently delete a suite with its test cases, executions and baselines.",
        destroys(),
        |OneSuite { suite_id }| write(|db| suites::delete_test_suite(db, suite_id)),
    );
    tools.tool(
        "get_test_coverage",
        "Show which endpoints have saved tests, which have none, and which test types are missing.",
        read_only(),
        |OneApi { api_id }| read(|db| coverage::test_coverage(db, api_id)),
    );
}
