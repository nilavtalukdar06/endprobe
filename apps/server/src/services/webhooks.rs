use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::Value;

use crate::compat::shorten;
use crate::db::{self, count, first, select};
use crate::error::Result;
use crate::models::{AsJson, Id, ReceivedRequest, Time, Webhook};
use crate::schemas::{AssertionSpec, ReplayResult, WaitResult, WebhookDetail};
use crate::services::execution::extraction::{split_root, walk_path};
use crate::services::execution::prepare::PreparedRequest;
use crate::services::execution::redaction::MASK;
use crate::services::execution::send::send_request;
use crate::services::listener::{self, Answer, Incoming};
use crate::services::mocks::url_name;
use crate::services::received::{self, Owner, Payload, mask};
use crate::services::runs::assertions::{judge, parse_body};
use crate::services::validation::require_http_url;
use crate::{bail, tool_error};

const POLL: Duration = Duration::from_millis(200);
const REPLAY_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_SHOWN_BODY: usize = 5_000;
const NOT_REPLAYED: [&str; 10] = [
    "host",
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "proxy-connection",
];

pub fn get(db: &Connection, id: Id) -> Result<Webhook> {
    first(db, "WHERE id = ?", [id])?
        .ok_or_else(|| tool_error!("No webhook with id {id}; list_webhooks shows the IDs"))
}

pub fn create(
    db: &Connection,
    name: &str,
    status_code: u16,
    response_body: &Value,
) -> Result<WebhookDetail> {
    let name = url_name(name)?;
    db.execute(
        "INSERT INTO webhooks (id, name, status_code, response_body, created_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (name) DO UPDATE
         SET status_code = excluded.status_code, response_body = excluded.response_body",
        params![
            Id::new(),
            name,
            status_code,
            AsJson(response_body),
            Time::now()
        ],
    )?;
    let webhook: Option<Webhook> = first(db, "WHERE name = ?", [&name])?;
    describe(
        db,
        &webhook.ok_or_else(|| tool_error!("The webhook was deleted meanwhile"))?,
    )
}

pub fn describe(db: &Connection, webhook: &Webhook) -> Result<WebhookDetail> {
    Ok(WebhookDetail {
        webhook_id: webhook.id,
        name: webhook.name.clone(),
        url: format!("{}/hook/{}", listener::base_url(db)?, webhook.name),
        status_code: webhook.status_code,
        response_body: webhook.response_body.clone(),
        received: count(
            db,
            "SELECT count(*) FROM received_requests WHERE webhook_id = ?",
            [webhook.id],
        )?,
        serving: listener::status(db)?,
    })
}

pub fn list(db: &Connection) -> Result<Vec<WebhookDetail>> {
    let webhooks: Vec<Webhook> = select(db, "ORDER BY name", [])?;
    webhooks
        .iter()
        .map(|webhook| describe(db, webhook))
        .collect()
}

pub fn delete(db: &Connection, id: Id) -> Result<String> {
    let webhook = get(db, id)?;
    db.execute("DELETE FROM webhooks WHERE id = ?", [id])?;
    Ok(webhook.name)
}

pub fn receive(name: &str, rest: &str, incoming: &Incoming) -> Result<Answer> {
    db::write(|db| {
        let webhook: Option<Webhook> = first(db, "WHERE name = ?", [name])?;
        let Some(webhook) = webhook else {
            return Ok(Answer::error(404, format!("There is no webhook '{name}'")));
        };
        let answer = match &webhook.response_body {
            Value::Null => Answer::empty(webhook.status_code),
            Value::String(text) => Answer {
                headers: vec![("content-type".into(), "text/plain".into())],
                body: text.clone().into_bytes(),
                ..Answer::empty(webhook.status_code)
            },
            body => Answer::json(webhook.status_code, body),
        };
        let owner = Owner::Webhook(webhook.id);
        received::store(db, owner, rest, incoming, answer.status, Vec::new())?;
        Ok(answer)
    })
}

fn field(request: &ReceivedRequest, payload: &Payload, field: &str) -> Result<Option<Value>> {
    let roots = ["method", "path", "query", "headers", "body"];
    let Some((source, path)) = split_root(field, &roots) else {
        bail!("field must start with method, path, query, headers or body");
    };
    let mut path = path.to_string();
    let node: Value = match source {
        "method" => request.method.clone().into(),
        "path" => request.path.clone().into(),
        "query" => payload.query_map().into(),
        "headers" => {
            path = path.to_lowercase();
            payload.header_map().into()
        }
        _ => payload.parsed_body(),
    };
    Ok(walk_path(&node, &path).ok().cloned())
}

fn mismatches(request: &ReceivedRequest, wanted: &[AssertionSpec]) -> Result<Vec<String>> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let payload = received::load(request)?;
    let problems = wanted.iter().filter_map(|wanted| {
        let found = field(request, &payload, &wanted.field);
        let verdict = judge(wanted.operator, &wanted.expected, found);
        if verdict.passed {
            return None;
        }
        let actual = if received::is_secret(&wanted.field) {
            MASK.into()
        } else {
            mask(&verdict.actual)
        };
        let reason = verdict
            .message
            .unwrap_or_else(|| format!("got {}", shorten(actual, 200)));
        Some(format!("{} {}: {reason}", wanted.field, wanted.operator))
    });
    Ok(problems.collect())
}

pub fn wait(
    id: Id,
    wanted: &[AssertionSpec],
    since_seconds: f64,
    wait_seconds: f64,
) -> Result<WaitResult> {
    db::read(|db| get(db, id))?;
    let back = chrono::Duration::milliseconds((since_seconds * 1000.0) as i64);
    let start = Time(Time::now().0 - back);
    let deadline = Instant::now() + Duration::from_secs_f64(wait_seconds);
    let mut looked_at = 0;
    let mut newest = Vec::new();
    loop {
        let found = db::read(|db| received::since(db, Owner::Webhook(id), start))?;
        for request in found.iter().skip(looked_at) {
            newest = mismatches(request, wanted)?;
            if newest.is_empty() {
                return Ok(WaitResult {
                    matched: true,
                    request: Some(received::describe(request)?),
                    received: found.len(),
                    mismatches: Vec::new(),
                    serving: db::read(listener::status)?,
                });
            }
        }
        looked_at = found.len();
        if Instant::now() >= deadline {
            return Ok(WaitResult {
                matched: false,
                request: None,
                received: looked_at,
                mismatches: newest,
                serving: db::read(listener::status)?,
            });
        }
        std::thread::sleep(POLL);
    }
}

pub fn replay(id: Id, url: &str) -> Result<ReplayResult> {
    let mut url = require_http_url(url, "url")?;
    let request = db::read(|db| received::get(db, id))?;
    if request.webhook_id.is_none() {
        bail!("Only requests that a webhook received can be replayed");
    }
    let payload = received::load(&request)?;
    if !payload.query.is_empty() && !url.contains('?') {
        url = format!("{url}?{}", payload.query);
    }
    let shown = url.split('?').next().unwrap_or_default().to_string();
    let mut prepared = PreparedRequest {
        websocket: None,
        account: None,
        login_cookie: None,
        api_id: None,
        environment_id: None,
        method: request.method.clone(),
        url: url.clone(),
        headers: payload
            .headers
            .iter()
            .filter(|(name, _)| !NOT_REPLAYED.contains(&name.as_str()))
            .cloned()
            .collect(),
        content: Some(payload.body()),
        body: Value::Null,
        oauth2: None,
        secrets: Default::default(),
        sensitive_headers: Vec::new(),
    };
    let outcome = send_request(&mut prepared, REPLAY_TIMEOUT);
    let is_local = ["//localhost", "//127.0.0.1", "//[::1]"]
        .iter()
        .any(|host| url.contains(host));
    let error = outcome.error.map(|error| {
        if is_local && listener::in_container() {
            return format!("{error}. For an app on the user's computer, use host.docker.internal");
        }
        error
    });
    let body = match parse_body(&outcome.response.body) {
        Value::String(text) if text.is_empty() => Value::Null,
        body => mask(&body),
    };
    Ok(ReplayResult {
        url: shown,
        status_code: outcome.status_code,
        duration_ms: outcome.duration_ms,
        body: shorten(body, MAX_SHOWN_BODY),
        error,
    })
}
