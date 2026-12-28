use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::builder::{
    build_baseline, has_conflicts, is_credential, is_sign_out, placeholder, status_assertion,
    success_status,
};
use super::context::EndpointContext;
use super::creators::with_records;
use super::sampling::{Schema, bounds, declared_value, flatten, property, schema_type};
use super::workflows::{
    ANY_TOKEN, SIGN_UP_PATH, find_field, find_token, id_expression, referenced_resource, resources,
};
use crate::compat::dumps;
use crate::models::{Id, Level, Operator, Phase, TestType};
use crate::schemas::{AssertionSpec, RequestTemplate, StepSpec, TestCaseSpec};
use crate::services::execution::auth::DEFAULT;

const AT_ONCE: usize = 5;
pub const ADMIN: &str = r#"(?i)"(?:role|roles|user_?role|account_?type|user_?type)":\[?"[^"]*admin|"is_?(?:admin|staff|superuser)":true"#;
const PASSWORD: &str = r#"(?i)"(?:hashed_?|encrypted_?)?(?:password|passwd|pwd)(?:_?(?:hash|digest|salt))?":"|\$2[abxy]\$\d\d\$|\$argon2|\$scrypt\$|pbkdf2_sha"#;
const PEOPLE: [&str; 7] = [
    "user", "account", "member", "customer", "profile", "people", "me",
];

static OWN_ACCOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)/(?:me|whoami|profile|account|user|current[-_]?user|userinfo)$").unwrap()
});

static PAGE_SIZE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:limit|per_?page|page_?size|size|take)$").unwrap());

#[derive(Clone)]
enum Actor {
    Default,
    Named(String),
    Token(String),
    Cookie(String, String),
}

impl Actor {
    fn send(&self, request: &mut RequestTemplate) {
        match self {
            Actor::Default => {}
            Actor::Named(name) => request.auth_as = Some(name.clone()),
            Actor::Token(variable) => {
                let token = format!("Bearer {}", placeholder(variable));
                request.headers.insert("Authorization".into(), token.into());
                request.use_auth = false;
            }
            Actor::Cookie(name, variable) => {
                let cookie = format!("{name}={}", placeholder(variable));
                request.headers.insert("Cookie".into(), cookie.into());
                request.use_auth = false;
            }
        }
    }
}

struct Account {
    steps: Vec<StepSpec>,
    actor: Actor,
}

struct Behaviors<'a> {
    all: &'a [EndpointContext],
    logins: &'a [String],
    notes: Vec<String>,
    cases: Vec<TestCaseSpec>,
}

struct Resource<'a> {
    name: String,
    create: &'a EndpointContext,
    list: Option<&'a EndpointContext>,
    read: Option<&'a EndpointContext>,
    update: Option<&'a EndpointContext>,
    delete: Option<&'a EndpointContext>,
}

fn is_sign_up(context: &EndpointContext) -> bool {
    let path = context.operation.path.trim_end_matches('/');
    context.operation.method == "POST" && SIGN_UP_PATH.is_match(path)
}

fn check(
    field: impl Into<String>,
    operator: Operator,
    expected: impl Into<Value>,
) -> AssertionSpec {
    AssertionSpec::new(field, operator, expected)
}

fn never(pattern: &str) -> AssertionSpec {
    check("body", Operator::NotMatches, pattern)
}

fn step(
    name: impl Into<String>,
    context: &EndpointContext,
    request: RequestTemplate,
    assertions: Vec<AssertionSpec>,
) -> StepSpec {
    StepSpec {
        name: name.into(),
        endpoint_id: Some(context.endpoint_id),
        request,
        extract: Map::new(),
        assertions,
        timeout_ms: None,
        parallel: None,
    }
}

fn also(context: &EndpointContext, codes: &[u16]) -> AssertionSpec {
    let mut expected: Vec<u16> = match success_status(context).expected {
        Value::Array(codes) => codes
            .iter()
            .filter_map(Value::as_u64)
            .map(|code| code as u16)
            .collect(),
        code => code.as_u64().map(|code| code as u16).into_iter().collect(),
    };
    expected.extend(codes);
    status_assertion(expected)
}

fn has_unique_value(body: &Value) -> bool {
    let text = body.to_string();
    ["{{$unique", "{{$digits", "{{$email}}"]
        .iter()
        .any(|start| text.contains(start))
}

fn with_other_values(body: &Value, prefix: &str) -> Value {
    if prefix.is_empty() {
        return body.clone();
    }
    let text = body
        .to_string()
        .replace("{{$email}}", &format!("{prefix}{{{{$email}}}}"))
        .replace("{{$unique}}", &format!("{{{{$unique:11}}}}{prefix}"));
    serde_json::from_str(&text).unwrap_or_else(|_| body.clone())
}

fn largest_page(list: &EndpointContext) -> Option<(String, Value)> {
    list.parameters().iter().find_map(|parameter| {
        let name = parameter["name"].as_str()?;
        if parameter["in"] != "query" || !PAGE_SIZE.is_match(name) {
            return None;
        }
        let (_, most) = bounds(&flatten(&parameter["schema"]));
        Some((name.to_string(), most.unwrap_or_else(|| 100.into())))
    })
}

fn is_comparable(name: &str, sent: &Schema, shown: &Schema) -> bool {
    let kind = schema_type(sent);
    let has_format = |schema: &Schema| {
        let format = schema.get("format").and_then(Value::as_str);
        format.is_some_and(|format| !["email", "uuid", "int32", "int64"].contains(&format))
    };
    matches!(kind, Some("string" | "integer" | "boolean"))
        && kind == schema_type(shown)
        && !has_format(sent)
        && !has_format(shown)
        && !name.to_lowercase().contains("password")
}

fn different(schema: &Schema, old: &Value) -> Option<Value> {
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        return options.iter().find(|option| *option != old).cloned();
    }
    match schema_type(schema)? {
        "boolean" => Some((old != &Value::Bool(true)).into()),
        "integer" => {
            let (low, high) = bounds(schema);
            let old = old.as_i64()?;
            let fits = |value: &i64| {
                low.as_ref().is_none_or(|low| Some(*value) >= low.as_i64())
                    && high
                        .as_ref()
                        .is_none_or(|high| Some(*value) <= high.as_i64())
            };
            [old + 1, old - 1].into_iter().find(fits)
        }
        .map(Value::from),
        "string" => {
            if schema.contains_key("pattern") || schema.contains_key("format") {
                return None;
            }
            let limit = |key: &str| schema.get(key).and_then(Value::as_u64);
            let most = limit("maxLength").unwrap_or(u64::MAX);
            let least = limit("minLength").unwrap_or(0);
            match (least, most) {
                (..=11, 11..) => Some("c{{$unique:10}}".into()),
                (12.., _) if most > least => Some(format!("c{{{{$unique:{least}}}}}").into()),
                _ => None,
            }
        }
        _ => None,
    }
}

impl<'a> Behaviors<'a> {
    fn find(&self, wanted: impl Fn(&EndpointContext) -> bool) -> Option<&'a EndpointContext> {
        self.all.iter().find(|context| wanted(context))
    }

    fn own_account(&self) -> Option<&'a EndpointContext> {
        self.find(|context| {
            let path = context.operation.path.trim_end_matches('/');
            context.secured && context.operation.method == "GET" && OWN_ACCOUNT.is_match(path)
        })
    }

    fn login(&self) -> Option<&'a EndpointContext> {
        self.find(|context| build_baseline(context).is_login())
    }

    fn session_cookie(&self) -> Option<String> {
        let mut schemes = self.all.iter().flat_map(|context| &context.schemes);
        let scheme = schemes.find(|scheme| scheme["in"] == "cookie")?;
        scheme["name"].as_str().map(str::to_string)
    }

    fn add(
        &mut self,
        name: String,
        description: &str,
        test_type: TestType,
        priority: Level,
        steps: Vec<StepSpec>,
    ) {
        self.cases.push(TestCaseSpec {
            api_id: self.all[0].api_id,
            name,
            description: Some(description.to_string()),
            test_type,
            priority,
            phase: Phase::Test,
            steps,
        });
    }

    fn sign_up(&self, prefix: &str, extra: &[(&str, Value)]) -> Option<Account> {
        let sign_up = self.find(|context| is_sign_up(context) && !context.secured)?;
        let baseline = build_baseline(sign_up);
        let mut request = baseline.request(false);
        request.body = with_other_values(&request.body, prefix);
        let account = request.body.clone();
        for (name, value) in extra {
            request
                .body
                .as_object_mut()?
                .insert(name.to_string(), value.clone());
        }
        let (variable, signs_up, logs_in) = match prefix {
            "" => ("account_token".to_string(), "Sign up", "Log in"),
            _ => (
                "other_account_token".to_string(),
                "Sign up another user",
                "Log in as the other user",
            ),
        };
        let mut first = step(signs_up, sign_up, request, vec![success_status(sign_up)]);
        let actor = Actor::Token(variable.clone());
        let token = find_token(sign_up.success_schema());
        if let Some(token) = token.filter(|_| self.session_cookie().is_none()) {
            first.extract.insert(variable, token.into());
            return Some(Account {
                steps: vec![first],
                actor,
            });
        }

        let login = self.login()?;
        let mut request = build_baseline(login).request(false);
        let known = |name: &str| {
            let fields = account.as_object()?;
            let same = fields
                .iter()
                .find(|(other, _)| other.eq_ignore_ascii_case(name));
            let either = || {
                let aliases = ["email", "username"];
                let is_alias = |name: &str| aliases.iter().any(|a| a.eq_ignore_ascii_case(name));
                fields
                    .iter()
                    .find(|(other, _)| is_alias(name) && is_alias(other))
            };
            same.or_else(either).map(|(_, value)| value.clone())
        };
        for (name, value) in request.body.as_object_mut()? {
            if is_credential(name) || name.eq_ignore_ascii_case("login") {
                *value = known(name)?;
            }
        }
        let cookie = self.session_cookie();
        let (token, actor) = match (cookie, login.success_schema()) {
            (Some(name), _) => (
                format!("cookies.{name}"),
                Actor::Cookie(name, variable.clone()),
            ),
            (None, Value::Null) => (ANY_TOKEN.to_string(), actor),
            (None, schema) => (find_token(schema)?, actor),
        };
        let mut second = step(logs_in, login, request, vec![success_status(login)]);
        second.extract.insert(variable, token.into());
        Some(Account {
            steps: vec![first, second],
            actor,
        })
    }

    fn main_account(&self) -> Option<Account> {
        if self.logins.iter().any(|name| name == DEFAULT) {
            return Some(Account {
                steps: Vec::new(),
                actor: Actor::Default,
            });
        }
        self.sign_up("", &[])
    }

    fn other_account(&self) -> Option<Account> {
        let named = |wanted: &str| {
            let mut logins = self.logins.iter();
            logins.find(|name| *name != DEFAULT && name.to_lowercase().contains(wanted))
        };
        let is_plain = |name: &&String| *name != DEFAULT && !name.to_lowercase().contains("admin");
        let found = named("other")
            .or_else(|| named("second"))
            .or_else(|| self.logins.iter().find(is_plain));
        match found {
            Some(name) => Some(Account {
                steps: Vec::new(),
                actor: Actor::Named(name.clone()),
            }),
            None => self.sign_up("b", &[]),
        }
    }

    fn resources(&self) -> Vec<Resource<'a>> {
        let mut found = Vec::new();
        for create in self.all {
            let path = create.operation.path.trim_end_matches('/');
            if create.operation.method != "POST"
                || path.ends_with('}')
                || is_sign_up(create)
                || is_sign_out(create)
                || build_baseline(create).is_login()
            {
                continue;
            }
            let Some(name) = resources(path).pop() else {
                continue;
            };
            let at = |method: &str, is_item: bool| {
                self.find(|context| {
                    let other = context.operation.path.trim_end_matches('/');
                    let rest = other.strip_prefix(path);
                    let is_same = match is_item {
                        true => rest.is_some_and(|rest| {
                            rest.starts_with("/{")
                                && rest.ends_with('}')
                                && rest.matches('{').count() == 1
                        }),
                        false => rest == Some(""),
                    };
                    context.operation.method == method && is_same
                })
            };
            let resource = Resource {
                name,
                create,
                list: at("GET", false),
                read: at("GET", true),
                update: at("PATCH", true).or_else(|| at("PUT", true)),
                delete: at("DELETE", true),
            };
            if id_expression(create, &resource.name).is_some() {
                found.push(resource);
            }
        }
        found
    }

    fn creation(&self, resource: &Resource<'_>, actor: &Actor) -> Vec<StepSpec> {
        let create = resource.create;
        let request = build_baseline(create).request(true);
        let label = format!("Create the {}", resource.name);
        let mut last = step(label, create, request, vec![success_status(create)]);
        if let Some(id) = id_expression(create, &resource.name) {
            last.extract.insert(self.id(resource), id.into());
        }
        let case = TestCaseSpec {
            api_id: create.api_id,
            name: String::new(),
            description: None,
            test_type: TestType::HappyPath,
            priority: Level::High,
            phase: Phase::Test,
            steps: vec![last],
        };
        let mut steps = with_records(case, create, self.all).steps;
        for step in &mut steps {
            actor.send(&mut step.request);
        }
        steps
    }

    fn id(&self, resource: &Resource<'_>) -> String {
        format!("{}_id", resource.name)
    }

    fn item_request(
        &self,
        resource: &Resource<'_>,
        steps: &[StepSpec],
        context: &EndpointContext,
        actor: &Actor,
    ) -> RequestTemplate {
        let mut request = build_baseline(context).request(true);
        if let Some(created) = steps.last() {
            let base = created.request.url.trim_end_matches('/');
            request.url = format!("{base}/{}", placeholder(&self.id(resource)));
        }
        actor.send(&mut request);
        request
    }

    fn comparable(
        &self,
        body: &Value,
        sent_by: &EndpointContext,
        shown_by: &EndpointContext,
    ) -> Vec<(String, String)> {
        let schema = build_baseline(sent_by).body_schema.unwrap_or_default();
        let mut found = Vec::new();
        for name in body.as_object().into_iter().flat_map(Map::keys) {
            if referenced_resource(name).is_some() {
                continue;
            }
            let Some(field) = find_field(shown_by.success_schema(), &[name]) else {
                continue;
            };
            let shown = field_schema(shown_by.success_schema(), &field);
            if is_comparable(name, &property(&schema, name), &shown) {
                found.push((name.clone(), field));
            }
        }
        found
    }

    fn lifecycle(&mut self, resource: &Resource<'_>) {
        if resource.read.is_none() && resource.delete.is_none() {
            return;
        }
        let Some(account) = self.account_for(resource.create) else {
            return;
        };
        let actor = account.actor;
        let mut steps = account.steps;
        steps.extend(self.creation(resource, &actor));
        let created = steps.len();
        let name = &resource.name;

        if let Some(read) = resource.read {
            let body = steps[created - 1].request.body.clone();
            let request = self.item_request(resource, &steps[..created], read, &actor);
            let mut assertions = vec![success_status(read)];
            for (field, shown) in self.comparable(&body, resource.create, read) {
                let variable = format!("sent_{field}");
                let sent = format!("request.body[\"{field}\"]");
                steps[created - 1]
                    .extract
                    .insert(variable.clone(), sent.into());
                assertions.push(check(shown, Operator::Equals, placeholder(&variable)));
            }
            let label = format!("Read the {name}");
            steps.push(step(label, read, request, assertions));
        }

        if let (Some(read), Some(update)) = (resource.read, resource.update) {
            let mut request = self.item_request(resource, &steps[..created], update, &actor);
            let schema = build_baseline(update).body_schema.unwrap_or_default();
            let old = steps[created - 1].request.body.clone();
            let mut changed = Map::new();
            let properties = schema.get("properties").and_then(Value::as_object);
            for name in properties.into_iter().flat_map(Map::keys) {
                let property = property(&schema, name);
                let old = old.get(name).or_else(|| declared_value(&property));
                let old = old.cloned().unwrap_or_default();
                if referenced_resource(name).is_none()
                    && let Some(value) = different(&property, &old)
                {
                    changed.insert(name.clone(), value);
                }
            }
            let fields = self.comparable(&changed.clone().into(), update, read);
            changed.retain(|name, _| fields.iter().any(|(field, _)| field == name));
            if !changed.is_empty() {
                if update.operation.method == "PATCH" {
                    request.body = Value::Object(Map::new());
                }
                if let Some(body) = request.body.as_object_mut() {
                    body.extend(changed);
                }
                let label = format!("Change the {name}");
                let mut change = step(label, update, request, vec![success_status(update)]);
                let mut assertions = vec![success_status(read)];
                for (field, shown) in fields {
                    let variable = format!("changed_{field}");
                    let sent = format!("request.body[\"{field}\"]");
                    change.extract.insert(variable.clone(), sent.into());
                    assertions.push(check(shown, Operator::Equals, placeholder(&variable)));
                }
                steps.push(change);
                let request = self.item_request(resource, &steps[..created], read, &actor);
                let label = format!("Read the changed {name}");
                steps.push(step(label, read, request, assertions));
            }
        }

        if let Some(delete) = resource.delete {
            let request = self.item_request(resource, &steps[..created], delete, &actor);
            let label = format!("Delete the {name}");
            let deletion = step(label, delete, request, vec![success_status(delete)]);
            let mut again = deletion.clone();
            steps.push(deletion);
            if let Some(read) = resource.read {
                let request = self.item_request(resource, &steps[..created], read, &actor);
                let label = format!("The {name} is gone");
                let gone = vec![status_assertion([404, 410])];
                steps.push(step(label, read, request, gone));
            }
            again.name = format!("Delete the {name} again");
            again.assertions = vec![also(delete, &[404, 410])];
            steps.push(again);
        }
        self.add(
            format!("{name}: what is saved, changed and deleted can be read back"),
            "Creates a record, reads it, changes it, reads it again, deletes it and checks that it \
             is gone.",
            TestType::HappyPath,
            Level::Critical,
            steps,
        );
    }

    fn duplicates(&mut self, create: &EndpointContext, name: &str) {
        let body = build_baseline(create).body;
        if !has_unique_value(&body) || !(has_conflicts(create) || is_sign_up(create)) {
            return;
        }
        let Some(account) = self.account_for(create) else {
            return;
        };
        let resource = Resource {
            name: name.to_string(),
            create,
            list: None,
            read: None,
            update: None,
            delete: None,
        };
        let mut steps = account.steps;
        steps.extend(match is_sign_up(create) {
            true => {
                let request = build_baseline(create).request(false);
                vec![step(
                    "Sign up",
                    create,
                    request,
                    vec![success_status(create)],
                )]
            }
            false => self.creation(&resource, &account.actor),
        });
        for step in &mut steps {
            step.extract
                .retain(|variable, _| *variable != self.id(&resource));
        }
        let mut again = steps[steps.len() - 1].clone();
        again.name = format!("Create the same {name} again");
        again.extract.clear();
        again.assertions = vec![status_assertion([400, 409, 422])];

        let mut together = steps.clone();
        steps.push(again);
        self.add(
            format!("{name}: a second one with the same unique value is refused"),
            "Sends the same request twice, one after the other.",
            TestType::EdgeCase,
            Level::High,
            steps,
        );
        if let Some(last) = together.last_mut() {
            last.name = format!("Create the same {name} {AT_ONCE} times at once");
            last.extract.clear();
            last.parallel = Some(AT_ONCE);
            last.assertions = vec![
                check("succeeded", Operator::Equals, 1),
                check("status", Operator::LessThan, 500),
            ];
        }
        self.add(
            format!("{name}: only one of several identical requests at once succeeds"),
            "Finds a uniqueness check that two requests can pass at the same moment.",
            TestType::EdgeCase,
            Level::High,
            together,
        );
    }

    fn account_for(&self, context: &EndpointContext) -> Option<Account> {
        if !context.secured {
            return Some(Account {
                steps: Vec::new(),
                actor: Actor::Default,
            });
        }
        self.main_account()
    }

    fn ownership(&mut self, resource: &Resource<'_>) {
        let item = [resource.read, resource.update, resource.delete];
        if !resource.create.secured || item.iter().flatten().all(|context| !context.secured) {
            return;
        }
        let other = self.other_account();
        let signs_up = other.as_ref().is_some_and(|other| !other.steps.is_empty());
        let owner = match signs_up && self.session_cookie().is_some() {
            true => self.sign_up("", &[]),
            false => self.main_account(),
        };
        let (Some(owner), Some(other)) = (owner, other) else {
            let note = "No test that accounts are kept apart: it needs a second account. Add one \
                        with configure_auth and name \"other_user\", then generate again";
            if !self.notes.iter().any(|known| known == note) {
                self.notes.push(note.into());
            }
            return;
        };
        let name = resource.name.clone();
        let mut steps = owner.steps;
        steps.extend(other.steps);
        steps.extend(self.creation(resource, &owner.actor));
        let created = steps.len();
        let mut made = Vec::new();
        let refused = || vec![status_assertion([403, 404])];
        let proof = |steps: &[StepSpec]| {
            let read = resource.read?;
            let request = self.item_request(resource, &steps[..created], read, &owner.actor);
            let label = format!("The owner can still read the {name}");
            Some(step(label, read, request, vec![success_status(read)]))
        };

        if let Some(read) = resource.read.filter(|context| context.secured) {
            let mut steps = steps.clone();
            let request = self.item_request(resource, &steps[..created], read, &other.actor);
            let label = format!("Another user reads the {name}");
            steps.push(step(label, read, request, refused()));
            let id = steps[created - 1].extract.get(&self.id(resource));
            let id = id.map(crate::compat::text).unwrap_or_default();
            let id = field_schema(resource.create.success_schema(), &id);
            let marker = match schema_type(&id) {
                Some("string") => Some(placeholder(&self.id(resource))),
                _ => {
                    let sent = steps[created - 1].request.body.to_string();
                    let is_marked = sent.contains("{{$unique}}") || sent.contains("{{$email}}");
                    is_marked.then(|| "{{$unique}}".to_string())
                }
            };
            let list = resource.list.filter(|list| list.secured);
            if let (Some(list), Some(marker)) = (list, marker) {
                let mut baseline = build_baseline(list);
                baseline.query.extend(largest_page(list));
                let mut request = baseline.request(true);
                request.url = steps[created - 1].request.url.clone();
                other.actor.send(&mut request);
                let label = format!("Another user lists every {name}");
                let hidden = never(&marker);
                let is_nested = list.operation.path.contains('{');
                let status = match is_nested {
                    true => also(list, &[403, 404]),
                    false => also(list, &[403]),
                };
                steps.push(step(label, list, request, vec![status, hidden]));
            }
            steps.extend(proof(&steps));
            made.push(self.ownership_case(&name, "read", steps));
        }

        let mut writes = steps;
        for (context, verb) in [(resource.update, "changes"), (resource.delete, "deletes")] {
            if let Some(context) = context.filter(|context| context.secured) {
                let request =
                    self.item_request(resource, &writes[..created], context, &other.actor);
                let label = format!("Another user {verb} the {name}");
                writes.push(step(label, context, request, refused()));
            }
        }
        if writes.len() > created {
            writes.extend(proof(&writes));
            made.push(self.ownership_case(&name, "change or delete", writes));
        }
        self.cases.extend(made);
    }

    fn ownership_case(&self, name: &str, verb: &str, steps: Vec<StepSpec>) -> TestCaseSpec {
        TestCaseSpec {
            api_id: self.all[0].api_id,
            name: format!("{name}: another user cannot {verb} it"),
            description: Some(
                "The last step proves that the record exists. Leave this case out if these \
                 records are meant to be shared."
                    .into(),
            ),
            test_type: TestType::Security,
            priority: Level::Critical,
            phase: Phase::Test,
            steps,
        }
    }

    fn privileges(&mut self) {
        let extra = [
            ("role", Value::from("admin")),
            ("is_admin", true.into()),
            ("isAdmin", true.into()),
        ];
        let Some(account) = self.sign_up("", &extra) else {
            return;
        };
        let refusable = [400, 401, 403, 422];
        let mut steps = account.steps;
        for step in &mut steps {
            let context = self
                .all
                .iter()
                .find(|c| Some(c.endpoint_id) == step.endpoint_id);
            step.assertions = vec![never(ADMIN)];
            step.assertions
                .extend(context.map(|context| also(context, &refusable)));
            for expression in step.extract.values_mut() {
                *expression = format!("{} || status", crate::compat::text(expression)).into();
            }
        }
        if let Some(own) = self.own_account() {
            let mut request = build_baseline(own).request(true);
            account.actor.send(&mut request);
            let assertions = vec![also(own, &[401]), never(ADMIN)];
            steps.push(step(
                "The new account is no admin",
                own,
                request,
                assertions,
            ));
        }
        self.add(
            "sign-up: a new account cannot make itself an admin".into(),
            "Sends role and admin fields with the sign-up, and reads the account back.",
            TestType::Security,
            Level::Critical,
            steps,
        );

        let update = self.own_account().and_then(|own| {
            self.find(|context| {
                context.operation.path == own.operation.path
                    && ["PATCH", "PUT"].contains(&context.operation.method.as_str())
            })
        });
        if let (Some(own), Some(update), Some(account)) =
            (self.own_account(), update, self.sign_up("", &[]))
        {
            let mut steps = account.steps;
            let mut request = build_baseline(update).request(true);
            for (name, value) in &extra {
                if let Some(body) = request.body.as_object_mut() {
                    body.insert(name.to_string(), value.clone());
                }
            }
            account.actor.send(&mut request);
            let status = check("status", Operator::LessThan, 500);
            let label = "Change the own account with admin fields";
            steps.push(step(label, update, request, vec![status, never(ADMIN)]));
            let mut request = build_baseline(own).request(true);
            account.actor.send(&mut request);
            let assertions = vec![success_status(own), never(ADMIN)];
            steps.push(step("The account is no admin", own, request, assertions));
            self.add(
                "own account: a user cannot make itself an admin".into(),
                "Sends role and admin fields with a change of the own account, and reads it back.",
                TestType::Security,
                Level::Critical,
                steps,
            );
        }
    }

    fn signed_in_request(&self) -> Option<&'a EndpointContext> {
        self.own_account().or_else(|| {
            self.find(|context| {
                context.secured
                    && context.operation.method == "GET"
                    && !context.operation.path.contains('{')
            })
        })
    }

    fn signing_out(&mut self) {
        let sign_out = self.find(|context| is_sign_out(context) && context.secured);
        let (Some(sign_out), Some(target)) = (sign_out, self.signed_in_request()) else {
            return;
        };
        let Some(account) = self.sign_up("", &[]) else {
            return;
        };
        let mut steps = account.steps;
        let mut request = build_baseline(target).request(true);
        account.actor.send(&mut request);
        let before = step(
            "The token works",
            target,
            request,
            vec![success_status(target)],
        );
        let mut after = before.clone();
        after.name = "The token no longer works".into();
        after.assertions = vec![status_assertion([401, 403])];
        let mut request = build_baseline(sign_out).request(true);
        account.actor.send(&mut request);
        steps.push(before);
        let done = vec![success_status(sign_out)];
        steps.push(step("Sign out", sign_out, request, done));
        steps.push(after);
        self.add(
            "sign-out: the token stops working".into(),
            "A signed token that is not kept on a list of ended sessions stays valid until it \
             expires, which this shows.",
            TestType::Security,
            Level::High,
            steps,
        );
    }

    fn passwords(&mut self) {
        let mut steps = Vec::new();
        let account = self.sign_up("", &[]);
        let actor = match &account {
            Some(account) => account.actor.clone(),
            None if self.logins.iter().any(|name| name == DEFAULT) => Actor::Default,
            None => return,
        };
        for mut step in account.into_iter().flat_map(|account| account.steps) {
            step.assertions.push(never(PASSWORD));
            steps.push(step);
        }
        let people: Vec<_> = self
            .all
            .iter()
            .filter(|context| {
                let path = &context.operation.path;
                context.operation.method == "GET"
                    && !path.contains('{')
                    && resources(path)
                        .last()
                        .is_some_and(|last| PEOPLE.contains(&last.as_str()))
            })
            .collect();
        for context in people {
            let mut request = build_baseline(context).request(true);
            actor.send(&mut request);
            let assertions = vec![also(context, &[401, 403]), never(PASSWORD)];
            steps.push(step(context.label(), context, request, assertions));
        }
        if steps.is_empty() {
            return;
        }
        self.add(
            "accounts: no response contains a password or its hash".into(),
            "Looks through the responses of sign-up, login and everything that lists people.",
            TestType::Security,
            Level::Critical,
            steps,
        );
    }
}

fn field_schema(schema: &Value, field: &str) -> Schema {
    let mut schema = flatten(schema);
    let path = field.strip_prefix("body").unwrap_or(field);
    for name in path.split('.').filter(|name| !name.is_empty()) {
        schema = property(&schema, name);
    }
    schema
}

pub fn behavior_cases(
    all: &[EndpointContext],
    wanted: &[Id],
    logins: &[String],
) -> (Vec<TestCaseSpec>, Vec<String>) {
    let mut behaviors = Behaviors {
        all,
        logins,
        notes: Vec::new(),
        cases: Vec::new(),
    };
    let is_wanted = |context: Option<&EndpointContext>| {
        wanted.is_empty() || context.is_some_and(|c| wanted.contains(&c.endpoint_id))
    };
    for resource in behaviors.resources() {
        let parts = [
            Some(resource.create),
            resource.list,
            resource.read,
            resource.update,
            resource.delete,
        ];
        if !parts.into_iter().any(is_wanted) {
            continue;
        }
        behaviors.lifecycle(&resource);
        behaviors.duplicates(resource.create, &resource.name);
        behaviors.ownership(&resource);
    }
    if let Some(sign_up) = behaviors.find(is_sign_up).filter(|c| is_wanted(Some(c))) {
        behaviors.duplicates(sign_up, "account");
    }
    behaviors.privileges();
    behaviors.signing_out();
    behaviors.passwords();

    let Behaviors {
        mut cases,
        mut notes,
        ..
    } = behaviors;
    cases.retain(|case| {
        let mut steps = case.steps.iter().filter_map(|step| step.endpoint_id);
        wanted.is_empty() || steps.any(|id| wanted.contains(&id))
    });
    let signs_up =
        |case: &TestCaseSpec| dumps(&serde_json::json!(case.steps)).contains("account_token");
    if cases.iter().any(signs_up) {
        notes.push(
            "Some cases sign up new accounts. If those must be confirmed by email first, add a \
             second account with configure_auth and name \"other_user\""
                .into(),
        );
    }
    (cases, notes)
}
