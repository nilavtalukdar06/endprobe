use std::collections::HashMap;

use serde_json::{Map, Value};

use super::builder::{
    PATH_PARAMETER, build_baseline, is_sign_out, placeholder, success_status, variable_name,
};
use super::context::EndpointContext;
use super::sampling::{property, schema_type};
use super::workflows::{id_expression, referenced_resource, resources};
use crate::models::Id;
use crate::schemas::{RequestTemplate, StepSpec, TestCaseSpec};

const MAX_DEPTH: usize = 4;

struct Creators<'a> {
    all: &'a [EndpointContext],
    secured: bool,
    steps: Vec<StepSpec>,
    made: HashMap<Id, String>,
    waiting: Vec<Id>,
}

fn collection_of<'p>(path: &'p str, parameter: &str) -> &'p str {
    let end = path.find(&format!("{{{parameter}}}")).unwrap_or(0);
    path[..end].trim_end_matches('/')
}

impl<'a> Creators<'a> {
    fn usable(&self, creator: &EndpointContext) -> bool {
        creator.operation.method == "POST"
            && (creator.secured || !self.secured)
            && !is_sign_out(creator)
            && !build_baseline(creator).is_login()
    }

    fn at(&self, path: &str) -> Option<&'a EndpointContext> {
        let mut all = self.all.iter();
        all.find(|c| c.operation.path.trim_end_matches('/') == path && self.usable(c))
    }

    fn of(&self, resource: &str) -> Option<&'a EndpointContext> {
        let creates = |context: &&EndpointContext| {
            let path = &context.operation.path;
            !path.trim_end_matches('/').ends_with('}')
                && resources(path).last().is_some_and(|last| last == resource)
        };
        let found = self.all.iter().filter(creates).filter(|c| self.usable(c));
        found.min_by_key(|c| c.operation.path.len())
    }

    fn create(&mut self, creator: &EndpointContext) -> Option<String> {
        if let Some(variable) = self.made.get(&creator.endpoint_id) {
            return Some(variable.clone());
        }
        if self.waiting.len() >= MAX_DEPTH || self.waiting.contains(&creator.endpoint_id) {
            return None;
        }
        let resource = resources(&creator.operation.path).pop()?;
        let expression = id_expression(creator, &resource)?;
        self.waiting.push(creator.endpoint_id);
        let mut request = build_baseline(creator).request(true);
        self.fill(creator, &mut request);
        self.waiting.pop();

        let variable = format!("{resource}_id");
        self.steps.push(StepSpec {
            name: format!("Create the {resource}"),
            endpoint_id: Some(creator.endpoint_id),
            request,
            extract: Map::from_iter([(variable.clone(), expression.into())]),
            assertions: vec![success_status(creator)],
            timeout_ms: None,
            parallel: None,
        });
        self.made.insert(creator.endpoint_id, variable.clone());
        Some(variable)
    }

    fn fill(&mut self, context: &EndpointContext, request: &mut RequestTemplate) {
        let path = &context.operation.path;
        for parameter in PATH_PARAMETER.captures_iter(path) {
            let wanted = placeholder(&parameter[1]);
            if !request.url.contains(&wanted) {
                continue;
            }
            let creator = self.at(collection_of(path, &parameter[1]));
            if let Some(variable) = creator.and_then(|creator| self.create(creator)) {
                request.url = request.url.replacen(&wanted, &placeholder(&variable), 1);
            }
        }

        let baseline = build_baseline(context);
        let Some(fields) = request.body.as_object_mut() else {
            return;
        };
        for (name, value) in fields {
            let Some(resource) = referenced_resource(name) else {
                continue;
            };
            let is_known = || {
                let mut paths = self.all.iter().map(|c| &c.operation.path);
                paths.any(|path| resources(path).contains(&resource))
            };
            if *value != baseline.body[name.as_str()] || !is_known() {
                continue;
            }
            let created = self.of(&resource).and_then(|creator| self.create(creator));
            let variable = created.unwrap_or_else(|| variable_name(name));
            let declared = baseline.body_schema.as_ref().map(|s| property(s, name));
            *value = match declared.as_ref().and_then(schema_type) {
                Some("string") => placeholder(&variable).into(),
                _ => Value::from(format!("{{{{{variable}|json}}}}")),
            };
        }
    }
}

pub fn is_creatable(context: &EndpointContext, all: &[EndpointContext]) -> bool {
    let path = &context.operation.path;
    let Some(last) = PATH_PARAMETER.captures_iter(path).last() else {
        return false;
    };
    let collection = collection_of(path, &last[1]);
    let creators = Creators {
        all,
        secured: true,
        steps: Vec::new(),
        made: HashMap::new(),
        waiting: Vec::new(),
    };
    let resource = resources(collection).pop();
    let id = |creator| id_expression(creator, &resource?);
    creators.at(collection).and_then(id).is_some()
}

pub fn with_records(
    mut case: TestCaseSpec,
    context: &EndpointContext,
    all: &[EndpointContext],
) -> TestCaseSpec {
    if case.steps.len() != 1 {
        return case;
    }
    let mut creators = Creators {
        all,
        secured: context.secured,
        steps: Vec::new(),
        made: HashMap::new(),
        waiting: vec![context.endpoint_id],
    };
    creators.fill(context, &mut case.steps[0].request);
    creators.steps.append(&mut case.steps);
    case.steps = creators.steps;
    case
}
