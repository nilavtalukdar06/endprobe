use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::find_schema;
use super::schema::{Kind, Operation, Schema, is_required, name, type_text, without_non_null};
use crate::bail;
use crate::compat::quoted;
use crate::error::Result;
use crate::models::{Id, Level, Operator, Phase, TestType};
use crate::schemas::{
    AssertionSpec, GeneratedTests, Params, RequestTemplate, StepSpec, TestCaseSpec,
};
use crate::services::generation::drafts::remember;

const MAX_CASES: usize = 200;

struct Generator<'a> {
    api_id: Id,
    path: &'a str,
    schema: &'a Schema<'a>,
}

impl Generator<'_> {
    fn case(
        &self,
        operation: &Operation<'_>,
        title: &str,
        test_type: TestType,
        body: Value,
        assertions: Vec<AssertionSpec>,
    ) -> TestCaseSpec {
        let label = format!("{} {}", operation.kind.as_str(), operation.name());
        TestCaseSpec {
            api_id: self.api_id,
            name: format!("{label}: {title}"),
            description: None,
            test_type,
            priority: match test_type {
                TestType::HappyPath => Level::High,
                _ => Level::Medium,
            },
            phase: Phase::Test,
            steps: vec![StepSpec {
                name: label,
                endpoint_id: None,
                request: RequestTemplate {
                    method: "POST".into(),
                    url: self.path.into(),
                    headers: Map::new(),
                    params: Params::default(),
                    body,
                    use_auth: true,
                },
                extract: Map::new(),
                assertions,
                timeout_ms: None,
            }],
        }
    }

    fn cases(&self, operation: &Operation<'_>) -> Vec<TestCaseSpec> {
        let schema = self.schema;
        let required: Vec<_> = operation
            .arguments()
            .iter()
            .filter(|argument| is_required(argument))
            .collect();
        let body = |arguments: &[&Value]| {
            json!({"query": schema.query(operation, arguments),
                   "variables": schema.variables(operation, arguments)})
        };
        let refused = || vec![AssertionSpec::new("body.errors", Operator::Type, "array")];

        let mut succeeds = vec![
            AssertionSpec::new("status", Operator::Equals, 200),
            AssertionSpec::new("body.errors", Operator::Exists, false),
        ];
        let field = format!("body.data.{}", operation.name());
        let returned = &operation.field["type"];
        succeeds.push(if returned["kind"] == "NON_NULL" {
            let expected = match (
                without_non_null(returned)["kind"].as_str(),
                name(without_non_null(returned)),
            ) {
                (Some("LIST"), _) => Some("array"),
                (Some("OBJECT" | "INTERFACE" | "UNION"), _) => Some("object"),
                (_, "Boolean") => Some("boolean"),
                (_, "Int") => Some("integer"),
                (_, "Float") => Some("number"),
                (_, "String" | "ID") => Some("string"),
                _ => None,
            };
            match expected {
                Some(kind) => AssertionSpec::new(field, Operator::Type, kind),
                None => AssertionSpec::new(field, Operator::NotEquals, Value::Null),
            }
        } else {
            AssertionSpec::new(field, Operator::Exists, true)
        });
        let mut cases = vec![self.case(
            operation,
            "valid request succeeds",
            TestType::HappyPath,
            body(&required),
            succeeds,
        )];

        for missing in &required {
            let others: Vec<_> = required
                .iter()
                .filter(|argument| name(argument) != name(missing))
                .copied()
                .collect();
            cases.push(self.case(
                operation,
                &format!("missing argument {}", name(missing)),
                TestType::EdgeCase,
                body(&others),
                refused(),
            ));
        }
        for argument in operation.arguments() {
            let Some(wrong) = schema.wrong_value(&argument["type"]) else {
                continue;
            };
            let mut arguments = required.clone();
            if !is_required(argument) {
                arguments.push(argument);
            }
            let mut body = body(&arguments);
            body["variables"][name(argument)] = wrong;
            let title = format!(
                "argument {}: not a valid {}",
                name(argument),
                type_text(without_non_null(&argument["type"]))
            );
            cases.push(self.case(operation, &title, TestType::EdgeCase, body, refused()));
        }
        cases
    }
}

pub fn generate_tests(
    db: &Connection,
    api_id: Id,
    path: Option<&str>,
    wanted: &[String],
    include_mutations: bool,
) -> Result<GeneratedTests> {
    let stored = find_schema(db, api_id, path)?;
    let schema = Schema::new(&stored.schema_document);
    let queries = schema.operations(Kind::Query);
    let mutations = schema.operations(Kind::Mutation);
    let mut notes = Vec::new();
    let mut chosen = Vec::new();
    if wanted.is_empty() {
        chosen.extend(queries);
        if include_mutations {
            chosen.extend(mutations);
        } else if !mutations.is_empty() {
            notes.push(format!(
                "Left out {} mutations, which change data; name them in operations or set \
                 include_mutations",
                mutations.len()
            ));
        }
    } else {
        for selector in wanted {
            let known = queries.iter().chain(&mutations);
            let matches = known.filter(|operation| {
                let own = operation.name();
                selector == own || *selector == format!("{} {own}", operation.kind.as_str())
            });
            let before = chosen.len();
            chosen.extend(matches.copied());
            if chosen.len() == before {
                bail!(
                    "No query or mutation {}; list_graphql_operations shows them",
                    quoted(selector)
                );
            }
        }
    }
    let generator = Generator {
        api_id,
        path: &stored.path,
        schema: &schema,
    };
    let mut cases: Vec<_> = chosen
        .iter()
        .flat_map(|operation| generator.cases(operation))
        .collect();
    if cases.len() > MAX_CASES {
        notes.push(format!(
            "Returned {MAX_CASES} of {} cases; name fewer operations to get the rest",
            cases.len()
        ));
        cases.truncate(MAX_CASES);
    }
    Ok(GeneratedTests {
        api_id,
        test_cases: remember(cases),
        notes,
    })
}
