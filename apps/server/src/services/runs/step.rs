use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use reqwest::Client;
use rusqlite::params;
use serde_json::{Map, Value, json};

use super::assertions::{Verdict, evaluate, judge, parse_body, resolve};
use super::plan::PlannedStep;
use super::runner::Target;
use crate::compat::{condense, shorten, text};
use crate::db::{self, first};
use crate::error::{Error, Result};
use crate::models::{AsJson, Assertion, Id, ReceivedRequest, StepStatus, Time, Webhook};
use crate::schemas::{ReceiveSpec, RequestSpec};
use crate::services::checks::contract::Contract;
use crate::services::execution::extraction::{
    extract_value, extract_with, is_sensitive_name, plain_text, walk_path,
};
use crate::services::execution::prepare::{PreparedRequest, RequestOptions, prepare_request};
use crate::services::execution::redaction::{MASK, Redactor, mask_headers};
use crate::services::execution::send::{Outcome, Sending, SharedToken, TIMEOUT, send_at_once};
use crate::services::execution::templating::{
    STARTED, TAKEN, substitute, substitute_expected, substitute_text,
};
use crate::services::execution::websocket::Timing;
use crate::services::execution::{Secrets, Variables};
use crate::services::received::{self, Owner, Payload};
use crate::services::{emails, listener};
use crate::{bail, tool_error};

const COOKIE: &str = "$cookie:";
const FIRST_PAUSE: Duration = Duration::from_millis(250);
const LONGEST_PAUSE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(200);
const MAX_STORED_BODY: usize = 20_000;
const MAX_STORED_VALUE: usize = 1_000;
const MAX_EXPLAINED_VALUE: usize = 100;
const SENSITIVE_FIELDS: [&str; 13] = [
    "access_token",
    "accesstoken",
    "refresh_token",
    "refreshtoken",
    "id_token",
    "token",
    "jwt",
    "password",
    "secret",
    "client_secret",
    "api_key",
    "apikey",
    "authorization",
];

fn sensitive_values(node: &Value, found: &mut Secrets) {
    match node {
        Value::Object(map) => {
            for (key, value) in map {
                match value {
                    Value::String(text)
                        if SENSITIVE_FIELDS.contains(&key.to_lowercase().as_str()) =>
                    {
                        found.insert(text.clone());
                    }
                    other => sensitive_values(other, found),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| sensitive_values(item, found)),
        _ => {}
    }
}

fn prepare(target: &Target, step: &PlannedStep, variables: &Variables) -> Result<PreparedRequest> {
    let mut spec: RequestSpec = serde_json::from_value(step.request.clone())
        .map_err(|error| tool_error!("The saved request is not valid: {error}"))?;
    spec.api_id = Some(target.api_id);
    db::read(|db| {
        let environment = first(db, "WHERE id = ?", [target.environment_id])?;
        prepare_request(
            db,
            &spec,
            RequestOptions {
                environment,
                overrides: Some(variables),
            },
        )
    })
}

#[derive(Default)]
pub struct Shared<'a> {
    pub client: Option<&'a Client>,
    pub token: Option<&'a SharedToken>,
    pub is_stopped: Option<&'a dyn Fn() -> bool>,
}

impl Shared<'_> {
    fn is_stopped(&self) -> bool {
        self.is_stopped.is_some_and(|is_stopped| is_stopped())
    }
}

pub struct Attempt<'a> {
    pub passed: bool,
    error: Option<String>,
    exchange: Option<Exchange<'a>>,
    message: Option<Message<'a>>,
    tries: usize,
}

impl<'a> Attempt<'a> {
    fn unsent(error: String) -> Attempt<'a> {
        Attempt {
            passed: false,
            error: Some(error),
            exchange: None,
            message: None,
            tries: 1,
        }
    }
}

impl Attempt<'_> {
    pub fn was_sent(&self) -> bool {
        self.exchange.is_some()
    }

    pub fn status_code(&self) -> Option<i64> {
        self.exchange.as_ref()?.outcome.status_code
    }

    pub fn network_error(&self) -> Option<String> {
        self.exchange.as_ref()?.outcome.error.clone()
    }

    pub fn request_preview(&self) -> Value {
        let Some(exchange) = &self.exchange else {
            return Value::Null;
        };
        let request = &exchange.prepared;
        Redactor::new(&exchange.secrets()).value(&json!({
            "method": request.method,
            "url": request.url,
            "body": request.body,
        }))
    }

    pub fn response_preview(&self, limit: usize) -> Value {
        let Some(exchange) = &self.exchange else {
            return Value::Null;
        };
        let body = parse_body(&exchange.outcome.response.body);
        shorten(Redactor::new(&exchange.secrets()).value(&body), limit)
    }

    pub fn spec_problems(&self, contract: &Contract) -> Vec<String> {
        let Some(exchange) = &self.exchange else {
            return Vec::new();
        };
        let redactor = Redactor::new(&exchange.secrets());
        let (request, outcome) = (&exchange.prepared, &exchange.outcome);
        let show = |text: &str| redactor.text(text);
        let found = contract.problems(&request.method, &request.url, outcome, &show);
        found.iter().map(|found| text(&found["problem"])).collect()
    }

    pub fn take_timing(&mut self) -> Option<Timing> {
        self.exchange.as_mut()?.outcome.conversation.take()
    }

    pub fn latency_ms(&self) -> Option<f64> {
        let outcome = &self.exchange.as_ref()?.outcome;
        outcome.status_code.and(outcome.latency_ms)
    }

    pub fn explain(&self) -> Option<String> {
        if self.passed {
            return None;
        }
        let Some(exchange) = &self.exchange else {
            return self.error.clone();
        };
        let failed = exchange
            .verdicts
            .iter()
            .find(|(_, judged)| !judged.verdict.passed);
        let reason = self.error.clone().or_else(|| {
            let (
                Assertion {
                    field, operator, ..
                },
                judged,
            ) = failed?;
            let verdict = &judged.verdict;
            let found = match (&verdict.message, field.as_str()) {
                (Some(message), _) => format!(": {message}"),
                (None, "status") => format!(", got {}", text(&verdict.actual)),
                _ => String::new(),
            };
            let expected = shorten(judged.expected.clone(), MAX_EXPLAINED_VALUE);
            Some(format!(
                "expected {field} {operator} {}{found}",
                text(&expected)
            ))
        });
        Some(Redactor::new(&exchange.secrets()).text(&reason?))
    }
}

pub fn step_timeout(step: &PlannedStep) -> Duration {
    let timeout = step.timeout_ms.filter(|timeout| *timeout > 0);
    timeout.map_or(TIMEOUT, |timeout| Duration::from_millis(timeout as u64))
}

pub fn run_step(
    target: &Target,
    case_id: Id,
    step: &PlannedStep,
    variables: &mut Variables,
    contract: Option<&Contract>,
    is_stopped: &dyn Fn() -> bool,
) -> Result<bool> {
    let shared = Shared {
        is_stopped: Some(is_stopped),
        ..Shared::default()
    };
    let done = attempt(target, step, variables, &shared)?;
    let passed = done.passed;
    let status = if passed {
        StepStatus::Passed
    } else {
        StepStatus::Failed
    };
    record(target, case_id, step, status, done, contract)?;
    Ok(passed)
}

pub fn attempt<'a>(
    target: &Target,
    step: &'a PlannedStep,
    variables: &mut Variables,
    shared: &Shared<'_>,
) -> Result<Attempt<'a>> {
    if let Some(receive) = &step.options.receive {
        return wait_for(receive, step, variables, shared);
    }
    let retry_for = step.options.retry_for_seconds.unwrap_or(0);
    let deadline = Instant::now() + Duration::from_secs(retry_for.into());
    let mut pause = FIRST_PAUSE;
    let mut tries = 1;
    loop {
        let mut done = send_once(target, step, variables, shared)?;
        done.tries = tries;
        let left = deadline.saturating_duration_since(Instant::now());
        if done.passed || !done.was_sent() || left.is_zero() || shared.is_stopped() {
            return Ok(done);
        }
        std::thread::sleep(pause.min(left));
        pause = (pause * 2).min(LONGEST_PAUSE);
        tries += 1;
    }
}

fn wait_for<'a>(
    receive: &ReceiveSpec,
    step: &'a PlannedStep,
    variables: &mut Variables,
    shared: &Shared<'_>,
) -> Result<Attempt<'a>> {
    let name = |given: &Option<String>| match given {
        Some(given) => substitute_text(given, variables).map(Some),
        None => Ok(None),
    };
    let names = name(&receive.email_to).and_then(|to| Ok((to, name(&receive.webhook)?)));
    let (to, webhook) = match names {
        Ok(names) => names,
        Err(Error::Tool(message)) => return Ok(Attempt::unsent(message)),
        Err(error) => return Err(error),
    };
    let known = db::read(|db| {
        let serving = listener::status(db)?;
        if let (false, Some(command)) = (serving.running, serving.start_command) {
            bail!("Nothing receives emails and webhooks; start it with: {command}");
        }
        let Some(webhook) = &webhook else {
            return match listener::smtp_address(db)? {
                Some(address) => Ok((Owner::Emails, address)),
                None => bail!("The running listener does not receive emails"),
            };
        };
        let found: Option<Webhook> = first(db, "WHERE name = ?", [webhook])?;
        match found {
            Some(found) => Ok((Owner::Webhook(found.id), String::new())),
            None => bail!("There is no webhook named '{webhook}'; add it with create_webhook"),
        }
    });
    let (owner, smtp) = match known {
        Ok(known) => known,
        Err(Error::Tool(message)) => return Ok(Attempt::unsent(message)),
        Err(error) => return Err(error),
    };

    let started = variables.get(STARTED).and_then(|text| text.parse().ok());
    let started = started.and_then(DateTime::from_timestamp_millis);
    let started = Time(started.unwrap_or_else(Utc::now).naive_utc());
    let timeout = step_timeout(step);
    let deadline = Instant::now() + timeout;
    let mut looked_at = 0;
    let mut newest: Option<Message<'a>> = None;
    loop {
        let found = db::read(|db| received::since(db, owner, started))?;
        for request in found.iter().skip(looked_at) {
            let payload = received::load(request)?;
            let is_taken = variables.contains_key(&format!("{TAKEN}{}", request.id));
            if is_taken || to.as_ref().is_some_and(|to| !emails::is_to(&payload, to)) {
                continue;
            }
            let message = Message::judge(request, payload, step, variables)?;
            if message
                .verdicts
                .iter()
                .all(|(_, judged)| judged.verdict.passed)
            {
                variables.insert(format!("{TAKEN}{}", request.id), String::new());
                return message.extract(step, variables);
            }
            newest = Some(message);
        }
        looked_at = found.len();
        if Instant::now() >= deadline || shared.is_stopped() {
            break;
        }
        std::thread::sleep(POLL);
    }
    let seconds = timeout.as_secs_f64();
    let error = match (&newest, to, webhook) {
        (Some(_), ..) => format!("Something arrived within {seconds} seconds, but did not match"),
        (None, Some(to), _) => format!(
            "No email to {to} arrived within {seconds} seconds. Check that the API sends its \
             emails to {smtp}, without encryption"
        ),
        (None, _, webhook) => format!(
            "The webhook '{}' received nothing within {seconds} seconds",
            webhook.unwrap_or_default()
        ),
    };
    Ok(Attempt {
        message: newest,
        ..Attempt::unsent(error)
    })
}

struct Message<'a> {
    request: ReceivedRequest,
    payload: Payload,
    verdicts: Vec<(&'a Assertion, Judged)>,
    secrets: Secrets,
}

impl<'a> Message<'a> {
    fn judge(
        request: &ReceivedRequest,
        payload: Payload,
        step: &'a PlannedStep,
        variables: &Variables,
    ) -> Result<Message<'a>> {
        let mut verdicts = Vec::new();
        for assertion in &step.assertions {
            let found = received::field(request, &payload, &assertion.field);
            let actual = found.as_ref().ok().cloned().flatten().unwrap_or_default();
            let expected = substitute_expected(&assertion.expected_value, variables, &actual)?;
            let judged = Judged {
                verdict: judge(assertion.operator, &expected, found),
                expected,
                reply: None,
            };
            verdicts.push((assertion, judged));
        }
        let mut secrets = Secrets::new();
        sensitive_values(&payload.parsed_body(), &mut secrets);
        let sensitive = variables.iter().filter(|(name, _)| is_sensitive_name(name));
        secrets.extend(sensitive.map(|(_, value)| value.clone()));
        Ok(Message {
            request: request.clone(),
            payload,
            verdicts,
            secrets,
        })
    }

    fn extract(mut self, step: &PlannedStep, variables: &mut Variables) -> Result<Attempt<'a>> {
        let mut problems = Vec::new();
        for (name, expression) in &step.extract {
            let expression = text(expression);
            let found = extract_with(&expression, &|path| {
                let value = received::field(&self.request, &self.payload, path)?;
                value.ok_or_else(|| tool_error!("nothing at {path}"))
            });
            match found {
                Ok(value) => {
                    if is_sensitive_name(name) {
                        self.secrets.insert(value.clone());
                    }
                    variables.insert(name.clone(), value);
                }
                Err(error) => {
                    problems.push(format!("could not extract {name} ({expression}): {error}"));
                }
            }
        }
        Ok(Attempt {
            passed: problems.is_empty(),
            error: (!problems.is_empty()).then(|| problems.join("; ")),
            exchange: None,
            message: Some(self),
            tries: 1,
        })
    }
}

fn send_once<'a>(
    target: &Target,
    step: &'a PlannedStep,
    variables: &mut Variables,
    shared: &Shared<'_>,
) -> Result<Attempt<'a>> {
    let mut prepared = match prepare(target, step, variables) {
        Ok(prepared) => prepared,
        Err(Error::Tool(message)) => {
            return Ok(Attempt::unsent(message));
        }
        Err(error) => return Err(error),
    };
    let sensitive = variables.iter().filter(|(name, _)| is_sensitive_name(name));
    prepared
        .secrets
        .extend(sensitive.map(|(_, value)| value.clone()));
    let known = variables.clone();
    for assertion in &step.assertions {
        if let Err(error) = substitute(&assertion.expected_value, &known) {
            return Ok(Attempt::unsent(format!(
                "Assertion on {}: {error}",
                assertion.field
            )));
        }
    }

    let jar = format!(
        "{COOKIE}{}:",
        prepared.account.as_deref().unwrap_or_default()
    );
    let is_free = prepared.login_cookie.is_some() || !prepared.has_header("Cookie");
    if prepared.account.is_some() && is_free {
        let kept = variables
            .iter()
            .filter_map(|(name, value)| Some((name.strip_prefix(&jar)?, value.as_str())));
        let mut cookies: BTreeMap<&str, &str> = BTreeMap::new();
        let login = prepared.login_cookie.iter();
        cookies.extend(login.map(|(name, value)| (name.as_str(), value.as_str())));
        cookies.extend(kept);
        let cookies: Vec<_> = cookies
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        if !cookies.is_empty() {
            prepared.set_header("Cookie", cookies.join("; "));
        }
    }

    let sending = Sending {
        timeout: step_timeout(step),
        client: shared.client,
        token: shared.token,
        ..Sending::default()
    };
    let mut outcomes = send_at_once(&mut prepared, &sending, step.options.parallel.unwrap_or(1));
    let statuses: Vec<_> = outcomes.iter().map(|outcome| outcome.status_code).collect();

    let mut problems = Vec::new();
    let mut verdicts = Vec::new();
    let mut chosen = None;
    if let Some(broken) = outcomes.iter().position(|outcome| outcome.error.is_some()) {
        problems.extend(outcomes[broken].error.clone());
        chosen = Some(broken);
    } else {
        for assertion in &step.assertions {
            let judged = judge_all(assertion, &outcomes, &statuses, &known)?;
            if !judged.verdict.passed {
                chosen = chosen.or(judged.reply);
            }
            verdicts.push((assertion, judged));
        }
    }
    let is_success = |status: &Option<i64>| matches!(status, Some(200..300));
    if step.assertions.is_empty() && problems.is_empty() {
        let refused = statuses.iter().position(|status| *status >= Some(400));
        if let Some((reply, status)) = refused.and_then(|reply| Some((reply, statuses[reply]?))) {
            problems.push(format!(
                "HTTP {status} (a step without assertions expects a status below 400)"
            ));
            chosen = Some(reply);
        }
    }
    let chosen = chosen
        .or_else(|| statuses.iter().position(is_success))
        .unwrap_or_default();
    let outcome = outcomes.swap_remove(chosen);
    if let (true, Some(_), None, Some(status)) = (
        problems.is_empty(),
        &prepared.websocket,
        &outcome.conversation,
        outcome.status_code,
    ) && !step
        .assertions
        .iter()
        .any(|assertion| assertion.field == "status")
    {
        problems.push(format!("HTTP {status}, so no WebSocket was opened"));
    }

    for name in &outcome.response.removed_cookies {
        variables.remove(&format!("{jar}{name}"));
    }
    for (name, value) in &outcome.response.cookies {
        variables.insert(format!("{jar}{name}"), text(value));
    }

    if problems.is_empty() && verdicts.iter().all(|(_, judged)| judged.verdict.passed) {
        for (name, expression) in &step.extract {
            let expression = text(expression);
            let sent = expression.strip_prefix("request.body");
            let found = match sent {
                Some(path) => walk_path(&prepared.body, path).and_then(plain_text),
                None => extract_value(&expression, outcome.status_code, &outcome.response),
            };
            match found {
                Ok(value) => {
                    if is_sensitive_name(&format!("{name} {expression}")) {
                        prepared.secrets.insert(value.clone());
                    }
                    variables.insert(name.clone(), value);
                }
                Err(error) => {
                    problems.push(format!("could not extract {name} ({expression}): {error}"));
                }
            }
        }
    }

    let passed = problems.is_empty() && verdicts.iter().all(|(_, judged)| judged.verdict.passed);
    Ok(Attempt {
        passed,
        error: (!problems.is_empty()).then(|| problems.join("; ")),
        exchange: Some(Exchange {
            prepared,
            outcome,
            verdicts,
            statuses,
        }),
        message: None,
        tries: 1,
    })
}

struct Judged {
    verdict: Verdict,
    expected: Value,
    reply: Option<usize>,
}

fn judge_all(
    assertion: &Assertion,
    outcomes: &[Outcome],
    statuses: &[Option<i64>],
    variables: &Variables,
) -> Result<Judged> {
    let Assertion {
        field,
        operator,
        expected_value,
        ..
    } = assertion;
    let together = match field.as_str() {
        "succeeded" => {
            let succeeded = statuses
                .iter()
                .flatten()
                .filter(|s| (200..300).contains(*s));
            Some(json!(succeeded.count()))
        }
        "statuses" => Some(json!(statuses)),
        _ => None,
    };
    if let Some(value) = together {
        let expected = substitute_expected(expected_value, variables, &value)?;
        return Ok(Judged {
            verdict: judge(*operator, &expected, Ok(Some(value))),
            expected,
            reply: None,
        });
    }
    let mut first = None;
    for (reply, outcome) in outcomes.iter().enumerate() {
        let actual = resolve(field, outcome).ok().flatten().unwrap_or_default();
        let expected = substitute_expected(expected_value, variables, &actual)?;
        let mut verdict = evaluate(field, *operator, &expected, outcome);
        if !verdict.passed {
            if outcomes.len() > 1 {
                let place = format!("reply {} of {}", reply + 1, outcomes.len());
                verdict.message = Some(match verdict.message {
                    Some(message) => format!("{place}: {message}"),
                    None => place,
                });
            }
            return Ok(Judged {
                verdict,
                expected,
                reply: Some(reply),
            });
        }
        first.get_or_insert(Judged {
            verdict,
            expected,
            reply: None,
        });
    }
    first.ok_or_else(|| Error::Internal("a step sent no request".into()))
}

pub fn record_skipped(target: &Target, case_id: Id, step: &PlannedStep) -> Result<()> {
    let skipped = Attempt::unsent("an earlier step failed".into());
    record(target, case_id, step, StepStatus::Skipped, skipped, None)
}

struct Exchange<'a> {
    prepared: PreparedRequest,
    outcome: Outcome,
    verdicts: Vec<(&'a Assertion, Judged)>,
    statuses: Vec<Option<i64>>,
}

impl Exchange<'_> {
    fn secrets(&self) -> Secrets {
        let mut secrets = self.prepared.secrets.clone();
        sensitive_values(&parse_body(&self.outcome.response.body), &mut secrets);
        secrets.extend(self.outcome.response.cookies.values().map(text));
        secrets
    }
}

fn record(
    target: &Target,
    case_id: Id,
    step: &PlannedStep,
    status: StepStatus,
    done: Attempt<'_>,
    contract: Option<&Contract>,
) -> Result<()> {
    let Attempt {
        error,
        exchange,
        message,
        tries,
        ..
    } = done;
    let mut secrets = Secrets::new();
    let mut body = Value::Null;
    if let Some(exchange) = &exchange {
        body = parse_body(&exchange.outcome.response.body);
        secrets = exchange.secrets();
    }
    if let Some(message) = &message {
        secrets = message.secrets.clone();
    }
    let redactor = Redactor::new(&secrets);

    let mut request_data = Value::Null;
    let mut response_data = Value::Null;
    let mut spec_problems = Value::Null;
    if let Some(Exchange {
        prepared,
        outcome,
        statuses,
        ..
    }) = &exchange
    {
        request_data = redactor.value(&json!({
            "method": prepared.method,
            "url": prepared.url,
            "headers": mask_headers(prepared.header_pairs(), &prepared.sensitive_headers),
            "body": condense(&prepared.body),
        }));
        let headers = outcome
            .response
            .headers
            .iter()
            .map(|(name, value)| (name, value.clone()));
        let headers = mask_headers(headers, &["set-cookie".to_string()]);
        let cookies = outcome.response.cookies.keys();
        response_data = json!({
            "headers": redactor.value(&headers),
            "cookies": cookies.map(|name| (name.clone(), MASK.into())).collect::<Map<_, _>>(),
            "body": shorten(redactor.value(&body), MAX_STORED_BODY),
        });
        if statuses.len() > 1 {
            response_data["statuses"] = json!(statuses);
        }
        if tries > 1 {
            response_data["tries"] = json!(tries);
        }
        if let (Some(contract), None) = (contract, &prepared.websocket) {
            let show = |text: &str| redactor.text(text);
            let found = contract.problems(&prepared.method, &prepared.url, outcome, &show);
            if !found.is_empty() {
                spec_problems = found.into();
            }
        }
    }
    if let Some(message) = &message {
        let shown = received::describe(&message.request)?;
        request_data = json!({"method": "RECEIVE", "url": message.request.path});
        response_data = json!({
            "headers": redactor.value(&shown.headers),
            "query": redactor.value(&shown.query),
            "body": redactor.value(&shown.body),
        });
    }
    let status_code = exchange
        .as_ref()
        .and_then(|exchange| exchange.outcome.status_code);
    let duration_ms = exchange
        .as_ref()
        .and_then(|exchange| exchange.outcome.duration_ms);

    db::write(|db| {
        let id = Id::new();
        db.execute(
            "INSERT INTO step_results
             (id, execution_id, test_case_id, test_step_id, status, request_data, response_data,
              actual_status_code, duration_ms, error_message, spec_problems)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                id,
                target.execution_id,
                case_id,
                step.id,
                status,
                AsJson(&request_data),
                AsJson(&response_data),
                status_code,
                duration_ms,
                redactor.optional(error.as_deref()),
                AsJson(&spec_problems),
            ],
        )?;
        let sent = exchange.iter().flat_map(|exchange| &exchange.verdicts);
        let received = message.iter().flat_map(|message| &message.verdicts);
        for (assertion, judged) in sent.chain(received) {
            let verdict = &judged.verdict;
            let status = if verdict.passed {
                StepStatus::Passed
            } else {
                StepStatus::Failed
            };
            let actual = shorten(redactor.value(&verdict.actual), MAX_STORED_VALUE);
            db.execute(
                "INSERT INTO assertion_results
                 (id, step_result_id, assertion_id, status, actual_value, expected_value,
                  error_message)
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![
                    Id::new(),
                    id,
                    assertion.id,
                    status,
                    AsJson(&actual),
                    AsJson(&redactor.value(&judged.expected)),
                    redactor.optional(verdict.message.as_deref()),
                ],
            )?;
        }
        Ok(())
    })
}
