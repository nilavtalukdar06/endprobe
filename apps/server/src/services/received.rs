use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use regex::Regex;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::compat::shorten;
use crate::db::{first, select};
use crate::error::Result;
use crate::models::{Id, ReceivedRequest, Time};
use crate::schemas::{ReceivedDetail, ReceivedItem};
use crate::security::{decrypt_value, encrypt_value};
use crate::services::execution::extraction::{split_root, walk_path};
use crate::services::execution::redaction::{MASK, mask_headers};
use crate::services::listener::Incoming;
use crate::{bail, tool_error};

const KEPT: i64 = 200;
const MAX_SHOWN_BODY: usize = 20_000;
static SECRET_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("(?i)token|secret|passw|(api|private)[_-]?key|authorization|cookie|credential|jwt")
        .unwrap()
});

#[derive(Clone, Copy)]
pub enum Owner {
    Mock(Id),
    Webhook(Id),
    Emails,
}

impl Owner {
    fn columns(self) -> (Option<Id>, Option<Id>) {
        match self {
            Owner::Mock(id) => (Some(id), None),
            Owner::Webhook(id) => (None, Some(id)),
            Owner::Emails => (None, None),
        }
    }
}

const OWNED: &str = "mock_server_id IS ?1 AND webhook_id IS ?2";

#[derive(Serialize, Deserialize)]
pub struct Payload {
    pub query: String,
    pub headers: Vec<(String, String)>,
    body: String,
    pub problems: Vec<String>,
}

impl Payload {
    pub fn new(query: String, headers: Vec<(String, String)>, body: &[u8]) -> Payload {
        Payload {
            query,
            headers,
            body: STANDARD.encode(body),
            problems: Vec::new(),
        }
    }

    pub fn body(&self) -> Vec<u8> {
        STANDARD.decode(&self.body).unwrap_or_default()
    }

    pub fn header_map(&self) -> Map<String, Value> {
        let mut map: Map<String, Value> = Map::new();
        for (name, value) in &self.headers {
            let joined = match map.get(name).and_then(Value::as_str) {
                Some(earlier) => format!("{earlier}, {value}"),
                None => value.clone(),
            };
            map.insert(name.clone(), joined.into());
        }
        map
    }

    pub fn query_map(&self) -> Map<String, Value> {
        fields(self.query.as_bytes())
    }

    pub fn parsed_body(&self) -> Value {
        let body = self.body();
        if body.is_empty() {
            return Value::Null;
        }
        if let Ok(parsed) = serde_json::from_slice(&body) {
            return parsed;
        }
        let is_form = self.headers.iter().any(|(name, value)| {
            name == "content-type" && value.starts_with("application/x-www-form-urlencoded")
        });
        if is_form {
            return fields(&body).into();
        }
        String::from_utf8_lossy(&body).into_owned().into()
    }
}

fn fields(encoded: &[u8]) -> Map<String, Value> {
    let mut map: Map<String, Value> = Map::new();
    for (name, value) in url::form_urlencoded::parse(encoded) {
        let value = Value::from(value.into_owned());
        match map.get_mut(name.as_ref()) {
            Some(Value::Array(values)) => values.push(value),
            Some(earlier) => *earlier = vec![earlier.take(), value].into(),
            None => drop(map.insert(name.into_owned(), value)),
        }
    }
    map
}

pub fn is_secret(name: &str) -> bool {
    SECRET_FIELD.is_match(name)
}

pub fn mask(value: &Value) -> Value {
    match value {
        Value::Array(items) => items.iter().map(mask).collect(),
        Value::Object(map) => map
            .iter()
            .map(|(name, value)| {
                let is_secret = is_secret(name) && !value.is_null();
                let shown = match value {
                    Value::Object(_) => mask(value),
                    _ if is_secret => MASK.into(),
                    _ => mask(value),
                };
                (name.clone(), shown)
            })
            .collect(),
        other => other.clone(),
    }
}

pub fn store(
    db: &Connection,
    owner: Owner,
    path: &str,
    incoming: &Incoming,
    status: u16,
    problems: Vec<String>,
) -> Result<()> {
    let headers = incoming.headers.clone();
    let mut payload = Payload::new(incoming.query.clone(), headers, &incoming.body);
    payload.problems = problems;
    keep(db, owner, &incoming.method, path, status, &payload)
}

pub fn keep(
    db: &Connection,
    owner: Owner,
    method: &str,
    path: &str,
    status: u16,
    payload: &Payload,
) -> Result<()> {
    let (mock, webhook) = owner.columns();
    db.execute(
        "INSERT INTO received_requests
         (id, mock_server_id, webhook_id, method, path, status_code, payload_encrypted,
          received_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            Id::new(),
            mock,
            webhook,
            method,
            path,
            status,
            encrypt_value(&serde_json::to_string(payload)?)?,
            Time::now(),
        ],
    )?;
    db.execute(
        &format!(
            "DELETE FROM received_requests WHERE {OWNED} AND rowid <= (
                SELECT rowid FROM received_requests WHERE {OWNED}
                ORDER BY rowid DESC LIMIT 1 OFFSET ?3
             )"
        ),
        params![mock, webhook, KEPT],
    )?;
    Ok(())
}

pub fn field(request: &ReceivedRequest, payload: &Payload, field: &str) -> Result<Option<Value>> {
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

pub fn load(request: &ReceivedRequest) -> Result<Payload> {
    Ok(serde_json::from_str(&decrypt_value(
        &request.payload_encrypted,
    )?)?)
}

pub fn get(db: &Connection, id: Id) -> Result<ReceivedRequest> {
    first(db, "WHERE id = ?", [id])?.ok_or_else(|| {
        tool_error!(
            "No received request with id {id}; list_received_requests shows the IDs. Only the \
             newest {KEPT} of each mock and webhook, and {KEPT} emails, are kept"
        )
    })
}

pub fn since(db: &Connection, owner: Owner, start: Time) -> Result<Vec<ReceivedRequest>> {
    let (mock, webhook) = owner.columns();
    select(
        db,
        &format!("WHERE {OWNED} AND received_at >= ?3 ORDER BY rowid"),
        params![mock, webhook, start],
    )
}

fn item(request: &ReceivedRequest, payload: &Payload) -> ReceivedItem {
    ReceivedItem {
        request_id: request.id,
        received_at: request.received_at,
        method: request.method.clone(),
        path: request.path.clone(),
        status_code: request.status_code,
        problems: payload.problems.clone(),
    }
}

pub fn list(db: &Connection, owner: Owner, limit: i64) -> Result<Vec<ReceivedItem>> {
    let (mock, webhook) = owner.columns();
    let found: Vec<ReceivedRequest> = select(
        db,
        &format!("WHERE {OWNED} ORDER BY rowid DESC LIMIT ?3"),
        params![mock, webhook, limit],
    )?;
    let items = found
        .iter()
        .map(|request| Ok(item(request, &load(request)?)));
    items.collect()
}

pub fn describe(request: &ReceivedRequest) -> Result<ReceivedDetail> {
    let payload = load(request)?;
    let headers = payload.header_map();
    let secret: Vec<_> = headers
        .keys()
        .filter(|name| is_secret(name))
        .cloned()
        .collect();
    let headers = headers.iter().map(|(name, value)| (name, value.clone()));
    Ok(ReceivedDetail {
        item: item(request, &payload),
        query: mask(&payload.query_map().into()),
        headers: mask_headers(headers, &secret),
        body: shorten(mask(&payload.parsed_body()), MAX_SHOWN_BODY),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secret_fields_are_masked() {
        let given = json!({
            "author": "Ann", "access_token": "x", "apiKey": 5, "password": null,
            "user": {"client-secret": ["a"]}, "tokens": {"count": 1},
        });
        let expected = json!({
            "author": "Ann", "access_token": "***", "apiKey": "***", "password": null,
            "user": {"client-secret": "***"}, "tokens": {"count": 1},
        });
        assert_eq!(mask(&given), expected);
    }
}
