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
use crate::services::execution::redaction::{MASK, mask_headers};
use crate::services::listener::Incoming;
use crate::tool_error;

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
}

impl Owner {
    fn column(self) -> (&'static str, Id) {
        match self {
            Owner::Mock(id) => ("mock_server_id", id),
            Owner::Webhook(id) => ("webhook_id", id),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Payload {
    pub query: String,
    pub headers: Vec<(String, String)>,
    body: String,
    pub problems: Vec<String>,
}

impl Payload {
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
    let (column, owner) = owner.column();
    let payload = Payload {
        query: incoming.query.clone(),
        headers: incoming.headers.clone(),
        body: STANDARD.encode(&incoming.body),
        problems,
    };
    db.execute(
        &format!(
            "INSERT INTO received_requests
             (id, {column}, method, path, status_code, payload_encrypted, received_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)"
        ),
        params![
            Id::new(),
            owner,
            incoming.method,
            path,
            status,
            encrypt_value(&serde_json::to_string(&payload)?)?,
            Time::now(),
        ],
    )?;
    db.execute(
        &format!(
            "DELETE FROM received_requests WHERE {column} = ?1 AND rowid <= (
                SELECT rowid FROM received_requests WHERE {column} = ?1
                ORDER BY rowid DESC LIMIT 1 OFFSET ?2
             )"
        ),
        params![owner, KEPT],
    )?;
    Ok(())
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
             newest {KEPT} of each mock and webhook are kept"
        )
    })
}

pub fn since(db: &Connection, owner: Owner, start: Time) -> Result<Vec<ReceivedRequest>> {
    let (column, owner) = owner.column();
    select(
        db,
        &format!("WHERE {column} = ? AND received_at >= ? ORDER BY rowid"),
        params![owner, start],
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
    let (column, owner) = owner.column();
    let found: Vec<ReceivedRequest> = select(
        db,
        &format!("WHERE {column} = ? ORDER BY rowid DESC LIMIT ?"),
        params![owner, limit],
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
