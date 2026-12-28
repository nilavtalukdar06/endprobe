use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::background::lock;
use super::checks::contract::Contract;
use super::environments::{ensure_active_environment, get_environment, require_unprotected};
use super::execution::Variables;
use super::execution::templating::{set_built_ins, substitute};
use super::generation::builder::{build_baseline, happy_path_cases, is_sign_out, rejected_status};
use super::generation::context::{EndpointContext, load_context, load_contexts};
use super::generation::creators::with_records;
use super::generation::drafts::remember;
use super::generation::sampling::{Schema, flatten, properties, property, required, schema_type};
use super::runs::plan::PlannedStep;
use super::runs::runner::Target;
use super::runs::step::{Attempt, Shared, attempt};
use crate::bail;
use crate::compat::{condense, head, quote, text, truthy};
use crate::db;
use crate::error::{Error, Result};
use crate::models::{Id, Level, Operator, TestType};
use crate::schemas::{
    AssertionSpec, FindingKind, FuzzFinding, FuzzResult, RequestTemplate, StepSpec, TestCaseSpec,
};
use crate::services::apis::get_api;

const AT_ONCE: usize = 8;
const MAX_FIELD_DEPTH: usize = 3;
const MAX_FINDINGS: usize = 20;
const MAX_ALSO: usize = 8;
const MAX_PREVIEW: usize = 500;
const LONG_TEXT: &str = "{{$repeat:a:20000}}";
const PIECES: [&str; 16] = [
    "'", "\"", "\\", "%", "_", ";", "--", "<", "&", "\n", "\t", "é", "😀", "\u{202e}", "a", "0",
];

pub struct FuzzSettings {
    pub endpoint_id: Id,
    pub environment_id: Option<Id>,
    pub requests: usize,
    pub seed: Option<u32>,
    pub max_seconds: f64,
    pub allow_protected: bool,
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit.max(1) as u64) as usize
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for last in (1..items.len()).rev() {
            items.swap(last, self.below(last + 1));
        }
    }

    fn text(&mut self) -> String {
        let count = 1 + self.below(12);
        (0..count)
            .map(|_| PIECES[self.below(PIECES.len())])
            .collect()
    }
}

#[derive(Clone, PartialEq)]
enum Place {
    Path(usize, String),
    Query(String),
    Header(String),
    Field(Vec<String>),
    Body,
}

impl Place {
    fn label(&self) -> String {
        match self {
            Place::Path(_, name) => format!("path {name}"),
            Place::Query(name) => format!("query {name}"),
            Place::Header(name) => format!("header {name}"),
            Place::Field(path) => format!("body {}", path.join(".")),
            Place::Body => "body".into(),
        }
    }
}

#[derive(Clone)]
struct Change {
    place: Place,
    title: String,
    value: Value,
}

impl Change {
    fn label(&self) -> String {
        format!("{} with {}", self.place.label(), self.title)
    }

    fn apply(&self, request: &mut RequestTemplate) {
        match &self.place {
            Place::Path(index, _) => {
                let mut segments: Vec<_> = request.url.split('/').map(str::to_string).collect();
                if let Some(segment) = segments.get_mut(*index) {
                    *segment = quote(&text(&self.value), "");
                }
                request.url = segments.join("/");
            }
            Place::Query(name) => drop(request.params.0.insert(name.clone(), self.value.clone())),
            Place::Header(name) => {
                let value = text(&self.value).into();
                request.headers.insert(name.clone(), value);
            }
            Place::Field(path) => {
                let mut node = &mut request.body;
                for name in path {
                    if !node.is_object() {
                        *node = json!({});
                    }
                    node = &mut node[name.as_str()];
                }
                *node = self.value.clone();
            }
            Place::Body => {
                request.body = self.value.clone();
                let json = "application/json".into();
                request.headers.entry("Content-Type").or_insert(json);
            }
        }
    }
}

fn text_values(schema: &Schema) -> Vec<(&'static str, Value)> {
    let limit = |key: &str| schema.get(key).and_then(Value::as_u64);
    let least = limit("minLength").unwrap_or(0) as usize;
    let most = limit("maxLength").unwrap_or(u64::MAX) as usize;
    let mut values = vec![
        ("empty text", String::new()),
        ("only spaces", "   ".into()),
        ("a single quote", "O'Brien".into()),
        ("a double quote and a backslash", "a\"b\\c".into()),
        ("SQL", "' OR 1=1 --".into()),
        ("wildcards", "100%_".into()),
        ("other scripts and emoji", "ñ 漢字 😀".into()),
        ("a null character", "a\0b".into()),
        ("line breaks", "a\r\nb".into()),
        ("markup", "<script>alert(1)</script>".into()),
        ("a file path", "../../etc/passwd".into()),
        ("format directives", "%s%n%x".into()),
        ("an expression", "${7*7}".into()),
        ("reversed text direction", "\u{202e}abc".into()),
    ];
    for (title, value) in &mut values {
        let length = value.chars().count();
        if length < least && *title != "empty text" {
            value.push_str(&"x".repeat((least - length).min(1000)));
        }
    }
    values.retain(|(_, value)| value.chars().count() <= most);
    let mut values: Vec<_> = values
        .into_iter()
        .map(|(title, value)| (title, value.into()))
        .collect();
    values.push(("20,000 characters", LONG_TEXT.into()));
    values
}

fn odd_values(schema: &Schema, is_required: bool, in_body: bool) -> Vec<(&'static str, Value)> {
    let kind = schema_type(schema);
    let mut values = match kind {
        Some("integer") => vec![
            ("zero", json!(0)),
            ("a negative number", json!(-1)),
            ("a number above 32 bits", json!(2_147_483_648_i64)),
            ("the largest 64-bit number", json!(i64::MAX)),
            ("the smallest 64-bit number", json!(i64::MIN)),
            ("a fraction", json!(1.5)),
        ],
        Some("number") => vec![
            ("zero", json!(0)),
            ("a negative number", json!(-1)),
            ("a huge number", json!(1e300)),
            ("a tiny number", json!(1e-300)),
        ],
        Some("array") => vec![
            ("an empty list", json!([])),
            ("a list in a list", json!([[]])),
            ("a list of null", json!([null])),
        ],
        Some("object") => vec![("an empty object", json!({}))],
        Some("boolean") => Vec::new(),
        _ => text_values(schema),
    };
    if !in_body {
        if kind.is_some_and(|kind| kind != "string") {
            values.push(("text", json!("abc'")));
        }
        return values;
    }
    if is_required {
        values.push(("null", Value::Null));
    }
    if kind.is_some() {
        for (other, title, value) in [
            ("string", "text", json!("abc")),
            ("integer", "a number", json!(12345)),
            ("boolean", "true", json!(true)),
            ("array", "a list", json!(["abc"])),
            ("object", "an object", json!({"a": {"b": "c"}})),
        ] {
            let same = kind == Some(other) || (kind == Some("number") && other == "integer");
            if !same {
                values.push((title, value));
            }
        }
    }
    values
}

fn field_changes(
    schema: &Schema,
    path: &[String],
    found: &mut Vec<(Place, Schema)>,
    changes: &mut Vec<Change>,
) {
    let needed = required(schema);
    for name in properties(schema).keys() {
        let declared = property(schema, name);
        if declared.get("readOnly").is_some_and(truthy) {
            continue;
        }
        let path = [path, std::slice::from_ref(name)].concat();
        let place = Place::Field(path.clone());
        let values = odd_values(&declared, needed.contains(name), true);
        changes.extend(values.into_iter().map(|(title, value)| Change {
            place: place.clone(),
            title: title.into(),
            value,
        }));
        if schema_type(&declared) == Some("object") && path.len() < MAX_FIELD_DEPTH {
            field_changes(&declared, &path, found, changes);
        }
        found.push((place, declared));
    }
}

fn single_changes(
    context: &EndpointContext,
    request: &RequestTemplate,
) -> (Vec<Change>, Vec<(Place, Schema)>) {
    let mut changes = Vec::new();
    let mut fields = Vec::new();
    let path = format!("{}{}", context.path_prefix, context.operation.path);
    let same_shape = path.split('/').count() == request.url.split('/').count();
    for parameter in context.parameters() {
        let name = text(&parameter["name"]);
        let place = match text(&parameter["in"]).as_str() {
            "query" => Place::Query(name),
            "header" if !name.eq_ignore_ascii_case("authorization") => Place::Header(name),
            "path" if same_shape => {
                let wanted = format!("{{{name}}}");
                match path.split('/').position(|segment| segment == wanted) {
                    Some(index) => Place::Path(index, name),
                    None => continue,
                }
            }
            _ => continue,
        };
        let schema = flatten(&parameter["schema"]);
        for (title, value) in odd_values(&schema, false, false) {
            let shown = text(&value);
            let fits = match place {
                Place::Header(_) => shown.chars().all(|c| (' '..='~').contains(&c)),
                Place::Path(..) => !shown.is_empty() && shown != LONG_TEXT,
                _ => shown != LONG_TEXT,
            };
            if fits {
                changes.push(Change {
                    place: place.clone(),
                    title: title.into(),
                    value,
                });
            }
        }
        fields.push((place, schema));
    }

    let baseline = build_baseline(context);
    if let Some(schema) = baseline
        .body_schema
        .as_ref()
        .filter(|_| !baseline.is_form())
    {
        field_changes(schema, &[], &mut fields, &mut changes);
        let nested = (0..200).fold(json!(1), |inner, _| json!([inner]));
        for (title, value) in [
            ("broken JSON", json!("{\"a\": ")),
            ("a list in place of an object", json!([])),
            ("the text null", json!("null")),
            ("the number 1", json!("1")),
            ("200 nested lists", nested),
        ] {
            changes.push(Change {
                place: Place::Body,
                title: title.into(),
                value,
            });
        }
    }
    (changes, fields)
}

fn combine(
    singles: &[Change],
    fields: &[(Place, Schema)],
    random: &mut Random,
) -> Option<Vec<Change>> {
    let usable: Vec<_> = singles
        .iter()
        .filter(|change| change.place != Place::Body)
        .collect();
    if usable.is_empty() {
        return None;
    }
    let mut changes: Vec<Change> = Vec::new();
    for _ in 0..1 + random.below(3) {
        let texts: Vec<_> = fields
            .iter()
            .filter(|(place, schema)| {
                matches!(place, Place::Field(_) | Place::Query(_))
                    && matches!(schema_type(schema), Some("string"))
                    && !schema.contains_key("enum")
            })
            .collect();
        let change = match random.below(2) {
            0 if !texts.is_empty() => {
                let value = random.text();
                Change {
                    place: texts[random.below(texts.len())].0.clone(),
                    title: format!("random text {}", json!(value)),
                    value: value.into(),
                }
            }
            _ => usable[random.below(usable.len())].clone(),
        };
        let clashes = changes
            .iter()
            .any(|other| match (&other.place, &change.place) {
                (Place::Field(a), Place::Field(b)) => a.starts_with(b) || b.starts_with(a),
                (a, b) => a == b,
            });
        if !clashes {
            changes.push(change);
        }
    }
    Some(changes)
}

struct Reply {
    status: Option<i64>,
    error: Option<String>,
    body: Value,
    sent: Value,
    problems: Vec<String>,
}

struct Prepared {
    target: Target,
    context_steps: Vec<StepSpec>,
    request: StepSpec,
    contract: Option<Contract>,
}

struct Fuzzer {
    prepared: Prepared,
    variables: Variables,
    deadline: Instant,
    sent: AtomicUsize,
    statuses: Mutex<BTreeMap<String, usize>>,
}

impl Fuzzer {
    fn request(&self, changes: &[Change]) -> StepSpec {
        let mut step = self.prepared.request.clone();
        for change in changes {
            change.apply(&mut step.request);
        }
        step
    }

    fn send(&self, changes: &[Change]) -> Result<Reply> {
        let step = PlannedStep::from_spec(&self.request(changes))?;
        let mut variables = self.variables.clone();
        set_built_ins(&mut variables);
        let done = attempt(
            &self.prepared.target,
            &step,
            &mut variables,
            &Shared::default(),
        )?;
        if !done.was_sent() {
            return Err(crate::tool_error!(
                "The request could not be sent: {}",
                done.explain().unwrap_or_default()
            ));
        }
        self.sent.fetch_add(1, Ordering::Relaxed);
        let status = done.status_code();
        let label = status.map_or("no response".to_string(), |status| status.to_string());
        *lock(&self.statuses).entry(label).or_default() += 1;
        Ok(Reply {
            status,
            error: done.network_error(),
            body: done.response_preview(MAX_PREVIEW),
            sent: done.request_preview(),
            problems: match (&self.prepared.contract, status) {
                (Some(contract), Some(200..300)) => done.spec_problems(contract),
                _ => Vec::new(),
            },
        })
    }

    fn is_over(&self) -> bool {
        Instant::now() >= self.deadline
    }

    fn send_all(&self, plans: &[Vec<Change>]) -> Result<Vec<Option<Reply>>> {
        let next = AtomicUsize::new(0);
        let replies: Mutex<Vec<Option<Reply>>> = Mutex::new(plans.iter().map(|_| None).collect());
        let work = || -> Result<()> {
            while !self.is_over() {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(changes) = plans.get(index) else {
                    break;
                };
                let reply = self.send(changes)?;
                lock(&replies)[index] = Some(reply);
            }
            Ok(())
        };
        thread::scope(|scope| {
            let workers: Vec<_> = (0..AT_ONCE).map(|_| scope.spawn(work)).collect();
            workers
                .into_iter()
                .try_for_each(|worker| match worker.join() {
                    Ok(result) => result,
                    Err(panic) => std::panic::resume_unwind(panic),
                })
        })?;
        Ok(replies
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner()))
    }
}

struct Judge<'a> {
    context: &'a EndpointContext,
    variables: &'a Variables,
    is_valid_accepted: bool,
}

impl Judge<'_> {
    fn breaks_schema(&self, request: &RequestTemplate) -> Option<String> {
        let mut variables = self.variables.clone();
        set_built_ins(&mut variables);
        let body = substitute(&request.body, &variables).ok()?;
        let body = match body {
            Value::String(raw) => serde_json::from_str(&raw).ok()?,
            body => body,
        };
        self.context.body_violation(&body)
    }

    fn judge(
        &self,
        changes: &[Change],
        request: &RequestTemplate,
        reply: &Reply,
    ) -> Option<FindingKind> {
        match reply.status {
            None => Some(FindingKind::NoResponse),
            Some(500..) => Some(FindingKind::ServerError),
            Some(200..300) => {
                let in_body =
                    |change: &Change| matches!(change.place, Place::Field(_) | Place::Body);
                let refusable = self.is_valid_accepted
                    && changes.iter().any(in_body)
                    && self.breaks_schema(request).is_some();
                refusable.then_some(FindingKind::AcceptedInvalid)
            }
            _ => None,
        }
    }
}

struct Group {
    kind: FindingKind,
    changes: Vec<Change>,
    also: Vec<String>,
}

fn places(changes: &[Change]) -> String {
    let labels: Vec<_> = changes.iter().map(|change| change.place.label()).collect();
    labels.join(", ")
}

fn prepare(
    db: &Connection,
    settings: &FuzzSettings,
    context: &EndpointContext,
) -> Result<Prepared> {
    let api = get_api(db, context.api_id)?;
    let environment = match settings.environment_id {
        Some(id) => get_environment(db, &api, id)?,
        None => ensure_active_environment(db, &api)?,
    };
    require_unprotected(&environment, settings.allow_protected)?;
    let all = load_contexts(db, context.api_id)?;
    let mut steps = with_records(happy_path_cases(context).remove(0), context, &all).steps;
    let mut request = steps
        .pop()
        .ok_or_else(|| Error::Internal("a generated case has no steps".into()))?;
    request.assertions.clear();
    Ok(Prepared {
        target: Target {
            execution_id: Id::new(),
            api_id: api.id,
            environment_id: environment.id,
        },
        context_steps: steps,
        request,
        contract: Contract::load(db, api.id, &environment)?,
    })
}

fn create_records(prepared: &Prepared) -> Result<Variables> {
    let mut variables = Variables::new();
    set_built_ins(&mut variables);
    for step in &prepared.context_steps {
        let planned = PlannedStep::from_spec(step)?;
        let done: Attempt<'_> = attempt(
            &prepared.target,
            &planned,
            &mut variables,
            &Shared::default(),
        )?;
        if !done.passed {
            bail!(
                "{} failed, and the endpoint needs that record: {}",
                step.name,
                done.explain().unwrap_or_default()
            );
        }
    }
    Ok(variables)
}

pub fn fuzz(settings: &FuzzSettings) -> Result<FuzzResult> {
    let (context, prepared) = db::write(|db| {
        let context = load_context(db, settings.endpoint_id)?;
        if is_sign_out(&context) {
            bail!("{} would end the configured login", context.label());
        }
        let prepared = prepare(db, settings, &context)?;
        Ok((context, prepared))
    })?;
    let seed = settings.seed.unwrap_or_else(|| {
        let id = uuid::Uuid::new_v4().as_u128();
        id as u32
    });
    let mut random = Random(seed.into());
    let mut notes = Vec::new();

    let (singles, fields) = single_changes(&context, &prepared.request.request);
    if singles.is_empty() {
        bail!(
            "{} documents no parameters or body to vary",
            context.label()
        );
    }
    let mut plans: Vec<Vec<Change>> = singles.iter().cloned().map(|change| vec![change]).collect();
    random.shuffle(&mut plans);
    if plans.len() > settings.requests {
        notes.push(format!(
            "{} requests cover only part of the {} single odd values; raise requests to try all",
            settings.requests,
            plans.len()
        ));
    }
    plans.truncate(settings.requests);
    while plans.len() < settings.requests {
        match combine(&singles, &fields, &mut random) {
            Some(changes) => plans.push(changes),
            None => break,
        }
    }

    let variables = create_records(&prepared)?;
    let fuzzer = Fuzzer {
        prepared,
        variables,
        deadline: Instant::now() + Duration::from_secs_f64(settings.max_seconds),
        sent: AtomicUsize::new(0),
        statuses: Mutex::new(BTreeMap::new()),
    };
    let deletes = context.operation.method == "DELETE";
    let valid = match deletes {
        true => None,
        false => Some(fuzzer.send(&[])?),
    };
    let is_valid_accepted = valid
        .as_ref()
        .is_some_and(|reply| matches!(reply.status, Some(200..300)));
    if let Some(reply) = valid.as_ref().filter(|_| !is_valid_accepted) {
        notes.push(match reply.status {
            Some(status) => format!(
                "The unchanged request already gets HTTP {status}, so most variations may be \
                 refused for the same reason. Set up its login or data first"
            ),
            None => "The unchanged request got no response".into(),
        });
        if reply.status.is_none() {
            bail!(
                "The API did not answer: {}",
                reply.error.clone().unwrap_or_default()
            );
        }
    }

    let judge = Judge {
        context: &context,
        variables: &fuzzer.variables,
        is_valid_accepted,
    };
    let mut groups: IndexMap<(FindingKind, String), Group> = IndexMap::new();
    let mut mismatches: IndexMap<String, (Vec<Change>, Reply)> = IndexMap::new();
    if let Some(reply) = valid {
        if let Some(kind) = judge.judge(&[], &fuzzer.request(&[]).request, &reply) {
            let group = Group {
                kind,
                changes: Vec::new(),
                also: Vec::new(),
            };
            groups.insert((kind, String::new()), group);
        }
        if let Some(problem) = reply.problems.first().cloned() {
            mismatches.insert(problem, (Vec::new(), reply));
        }
    }
    let always_fails = !groups.is_empty();

    let replies = fuzzer.send_all(&plans)?;
    let unsent = replies.iter().filter(|reply| reply.is_none()).count();
    if unsent > 0 {
        notes.push(format!(
            "Stopped after {} seconds with {unsent} requests not sent; raise max_seconds to send \
             them",
            settings.max_seconds
        ));
    }
    let mut results: Vec<_> = plans
        .into_iter()
        .zip(replies)
        .filter_map(|(changes, reply)| Some((changes, reply?)))
        .collect();
    results.sort_by_key(|(changes, _)| changes.len());
    for (mut changes, reply) in results {
        let kind = judge.judge(&changes, &fuzzer.request(&changes).request, &reply);
        for problem in &reply.problems {
            if !mismatches.contains_key(problem) && kind.is_none() {
                let sample = Reply {
                    status: reply.status,
                    error: None,
                    body: reply.body.clone(),
                    sent: reply.sent.clone(),
                    problems: Vec::new(),
                };
                mismatches.insert(problem.clone(), (changes.clone(), sample));
            }
        }
        let Some(kind) = kind.filter(|_| !always_fails) else {
            continue;
        };
        if changes.len() > 1 {
            let is_known = |change: &Change| groups.contains_key(&(kind, change.place.label()));
            if changes.iter().any(is_known) || groups.len() >= MAX_FINDINGS {
                continue;
            }
            let mut index = 0;
            while changes.len() > 1 && index < changes.len() {
                let mut fewer = changes.clone();
                fewer.remove(index);
                let reply = fuzzer.send(&fewer)?;
                let request = fuzzer.request(&fewer).request;
                match judge.judge(&fewer, &request, &reply) == Some(kind) {
                    true => changes = fewer,
                    false => index += 1,
                }
            }
        }
        let key = (kind, places(&changes));
        match groups.get_mut(&key) {
            Some(group) => {
                let size = |changes: &[Change]| -> usize {
                    changes.iter().map(|c| c.value.to_string().len()).sum()
                };
                let title = |changes: &[Change]| {
                    let titles: Vec<_> = changes.iter().map(|c| c.title.clone()).collect();
                    titles.join(", ")
                };
                let mut other = changes;
                if size(&other) < size(&group.changes) {
                    std::mem::swap(&mut other, &mut group.changes);
                }
                let title = title(&other);
                if !group.also.contains(&title) {
                    group.also.push(title);
                }
            }
            None => {
                let group = Group {
                    kind,
                    changes,
                    also: Vec::new(),
                };
                groups.insert(key, group);
            }
        }
    }
    if groups.len() > MAX_FINDINGS {
        notes.push(format!(
            "Listed {MAX_FINDINGS} of {} findings; fix these first and run it again",
            groups.len()
        ));
    }

    let mut findings = Vec::new();
    let mut cases = Vec::new();
    let mut chosen: Vec<_> = groups.into_values().collect();
    chosen.sort_by_key(|group| group.kind);
    chosen.truncate(MAX_FINDINGS);
    for mut group in chosen {
        let step = fuzzer.request(&group.changes);
        let reply = fuzzer.send(&group.changes)?;
        let again = judge.judge(&group.changes, &step.request, &reply);
        let labels: Vec<_> = group.changes.iter().map(Change::label).collect();
        let with = match labels.is_empty() {
            true => "the valid request".to_string(),
            false => labels.join(" and "),
        };
        let effect = match group.kind {
            FindingKind::ServerError => {
                let status = reply.status.filter(|status| *status >= 500).unwrap_or(500);
                format!("answers {status}")
            }
            FindingKind::NoResponse => {
                let error = reply.error.clone().unwrap_or_default();
                format!("gives no response ({error})")
            }
            FindingKind::AcceptedInvalid => format!(
                "is accepted, although the document forbids it: {}",
                judge.breaks_schema(&step.request).unwrap_or_default()
            ),
            FindingKind::ResponseMismatch => String::new(),
        };
        cases.push(case_for(&context, &fuzzer, &with, group.kind, step));
        group.also.truncate(MAX_ALSO);
        findings.push(FuzzFinding {
            kind: group.kind,
            summary: format!("{with} {effect}"),
            status_code: reply.status,
            request: condense(&reply.sent),
            response_body: reply.body,
            also_with: group.also,
            reproducible: again == Some(group.kind),
            draft_id: None,
        });
    }
    let made = (!cases.is_empty()).then(|| remember(context.api_id, cases, Vec::new()));
    if let Some(made) = &made {
        for (finding, line) in findings.iter_mut().zip(&made.test_cases) {
            finding.draft_id = Some(line.draft_id.clone());
        }
    }
    for (problem, (_, reply)) in mismatches.into_iter().take(MAX_FINDINGS) {
        findings.push(FuzzFinding {
            kind: FindingKind::ResponseMismatch,
            summary: format!("The response differs from the document: {problem}"),
            status_code: reply.status,
            request: condense(&reply.sent),
            response_body: reply.body,
            also_with: Vec::new(),
            reproducible: true,
            draft_id: None,
        });
    }

    let statuses = std::mem::take(&mut *lock(&fuzzer.statuses));
    if let Some(limited) = statuses.get("429") {
        notes.push(format!(
            "The API's rate limit refused {limited} requests, so they tested nothing. Switch the \
             limit off on the test server"
        ));
    }
    Ok(FuzzResult {
        endpoint_id: context.endpoint_id,
        endpoint: context.label(),
        seed,
        requests_sent: fuzzer.sent.load(Ordering::Relaxed),
        statuses,
        findings,
        batch_id: made.map(|made| made.batch_id),
        notes,
    })
}

fn case_for(
    context: &EndpointContext,
    fuzzer: &Fuzzer,
    with: &str,
    kind: FindingKind,
    mut step: StepSpec,
) -> TestCaseSpec {
    step.assertions = vec![match kind {
        FindingKind::AcceptedInvalid => rejected_status(context, &[]),
        _ => AssertionSpec::new("status", Operator::LessThan, 500),
    }];
    let title = match kind {
        FindingKind::AcceptedInvalid => "is refused",
        _ => "does not crash the API",
    };
    let mut case = happy_path_cases(context).remove(0);
    case.name = format!("{}: {} {title}", context.label(), head(with, 150));
    case.description = Some("Found by fuzz_endpoint.".into());
    case.test_type = TestType::EdgeCase;
    case.priority = Level::High;
    case.steps = fuzzer.prepared.context_steps.clone();
    case.steps.push(step);
    case
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seed_repeats_the_order() {
        let numbers = |seed| {
            let mut random = Random(seed);
            let mut items: Vec<_> = (0..20).collect();
            random.shuffle(&mut items);
            (items, random.text())
        };
        assert_eq!(numbers(7), numbers(7));
        assert_ne!(numbers(7).0, numbers(8).0);
    }

    #[test]
    fn texts_respect_their_limits() {
        let schema = flatten(&json!({"type": "string", "minLength": 5, "maxLength": 8}));
        let values = text_values(&schema);
        let quote = values.iter().find(|(title, _)| *title == "a single quote");
        assert_eq!(quote.unwrap().1, "O'Brien");
        assert!(!values.iter().any(|(title, _)| *title == "markup"));
        let spaces = values.iter().find(|(title, _)| *title == "only spaces");
        assert_eq!(spaces.unwrap().1, "   xx");
    }
}
