mod answer;
mod checks;
mod records;

use rusqlite::{Connection, params};
use serde_json::Value;

pub use answer::answer;

use crate::bail;
use crate::db::{first, select};
use crate::error::Result;
use crate::models::{AsJson, Id, MockResponse, MockServer, Time};
use crate::schemas::{MockResponseDetail, MockServerDetail, Strings};
use crate::services::apis::get_api;
use crate::services::checks::contract::{candidate_paths, match_operation};
use crate::services::discovery::require_spec;
use crate::services::generation::context::spec_base_path;
use crate::services::listener;
use crate::services::openapi::extract_operations;
use crate::tool_error;

const LONGEST_NAME: usize = 60;

pub struct MockSettings {
    pub stateful: bool,
    pub validate_requests: bool,
    pub require_auth: bool,
}

pub struct NewResponse {
    pub method: String,
    pub path: String,
    pub status_code: u16,
    pub headers: Strings,
    pub body: Option<Value>,
    pub delay_ms: u32,
    pub times: Option<i64>,
}

pub fn slug(name: &str) -> String {
    let plain: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let words: Vec<_> = plain.split('-').filter(|word| !word.is_empty()).collect();
    let slug: String = words.join("-").chars().take(LONGEST_NAME).collect();
    slug.trim_end_matches('-').to_string()
}

pub fn url_name(name: &str) -> Result<String> {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
    if name.is_empty() || name.len() > LONGEST_NAME || !name.chars().all(allowed) {
        bail!(
            "name is part of the URL: use up to {LONGEST_NAME} lowercase letters, digits, - and _"
        );
    }
    Ok(name.to_string())
}

pub fn get(db: &Connection, id: Id) -> Result<MockServer> {
    first(db, "WHERE id = ?", [id])?
        .ok_or_else(|| tool_error!("No mock server with id {id}; list_mock_servers shows the IDs"))
}

pub fn create(
    db: &Connection,
    api_id: Id,
    name: Option<String>,
    settings: &MockSettings,
) -> Result<MockServerDetail> {
    let api = get_api(db, api_id)?;
    require_spec(db, api_id)?;
    let name = match name {
        Some(name) => url_name(&name)?,
        None => match slug(&api.name) {
            slug if slug.is_empty() => "api".into(),
            slug => slug,
        },
    };
    let existing: Option<MockServer> = first(db, "WHERE name = ?", [&name])?;
    let id = match existing {
        Some(mock) if mock.api_id != api.id => {
            bail!("The mock server '{name}' belongs to another API; choose a different name")
        }
        Some(mock) => {
            db.execute(
                "UPDATE mock_servers SET stateful = ?, validate_requests = ?, require_auth = ?
                 WHERE id = ?",
                params![
                    settings.stateful,
                    settings.validate_requests,
                    settings.require_auth,
                    mock.id
                ],
            )?;
            mock.id
        }
        None => {
            let id = Id::new();
            db.execute(
                "INSERT INTO mock_servers
                 (id, api_id, name, stateful, validate_requests, require_auth, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![
                    id,
                    api.id,
                    name,
                    settings.stateful,
                    settings.validate_requests,
                    settings.require_auth,
                    Time::now()
                ],
            )?;
            id
        }
    };
    describe(db, &get(db, id)?)
}

pub fn describe(db: &Connection, mock: &MockServer) -> Result<MockServerDetail> {
    let responses: Vec<MockResponse> = select(
        db,
        "WHERE mock_server_id = ? AND (times_left IS NULL OR times_left > 0) ORDER BY rowid",
        [mock.id],
    )?;
    let responses = responses.into_iter().map(|response| MockResponseDetail {
        method: response.method,
        path: response.path,
        status_code: response.status_code,
        headers: response.headers.as_object().cloned().unwrap_or_default(),
        body: response.body,
        delay_ms: response.delay_ms,
        times_left: response.times_left,
    });
    Ok(MockServerDetail {
        mock_id: mock.id,
        api_id: mock.api_id,
        name: mock.name.clone(),
        url: format!("{}/mock/{}", listener::base_url(db)?, mock.name),
        stateful: mock.stateful,
        validate_requests: mock.validate_requests,
        require_auth: mock.require_auth,
        responses: responses.collect(),
        serving: listener::status(db)?,
    })
}

pub fn list(db: &Connection, api_id: Option<Id>) -> Result<Vec<MockServerDetail>> {
    let mocks: Vec<MockServer> = select(
        db,
        "WHERE ?1 IS NULL OR api_id = ?1 ORDER BY name",
        [api_id],
    )?;
    mocks.iter().map(|mock| describe(db, mock)).collect()
}

pub fn set_response(db: &Connection, id: Id, response: NewResponse) -> Result<MockServerDetail> {
    let mock = get(db, id)?;
    let document = require_spec(db, mock.api_id)?.spec_document;
    let operations = extract_operations(&document);
    let method = response.method.to_uppercase();
    if !response.path.starts_with('/') {
        bail!("path must start with /, such as /users/{{id}} or /users/7");
    }
    let as_written = operations.get(&(method.clone(), response.path.clone()));
    let path = if as_written.is_some() {
        response.path
    } else {
        let paths = candidate_paths(&response.path, &[], &spec_base_path(&document));
        let found = paths.iter().find(|path| {
            match_operation(operations.values(), &method, std::slice::from_ref(path)).is_some()
        });
        found.cloned().ok_or_else(|| {
            tool_error!(
                "The API has no {method} {}; list_endpoints shows what it has",
                response.path
            )
        })?
    };
    db.execute(
        "INSERT OR REPLACE INTO mock_responses
         (id, mock_server_id, method, path, status_code, headers, body, has_body, delay_ms,
          times_left)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            Id::new(),
            mock.id,
            method,
            path,
            response.status_code,
            AsJson(&response.headers.into()),
            AsJson(response.body.as_ref().unwrap_or(&Value::Null)),
            response.body.is_some(),
            response.delay_ms,
            response.times,
        ],
    )?;
    describe(db, &mock)
}

pub fn reset(db: &Connection, id: Id, keep_responses: bool) -> Result<MockServerDetail> {
    let mock = get(db, id)?;
    db.execute(
        "UPDATE mock_servers SET resets = resets + 1 WHERE id = ?",
        [id],
    )?;
    db.execute(
        "DELETE FROM received_requests WHERE mock_server_id = ?",
        [id],
    )?;
    if !keep_responses {
        db.execute("DELETE FROM mock_responses WHERE mock_server_id = ?", [id])?;
    }
    describe(db, &mock)
}

pub fn delete(db: &Connection, id: Id) -> Result<String> {
    let mock = get(db, id)?;
    db.execute("DELETE FROM mock_servers WHERE id = ?", [id])?;
    Ok(mock.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_in_urls() {
        assert_eq!(slug(" My Shop: API (v2) "), "my-shop-api-v2");
        assert_eq!(slug("日本"), "");
        assert!(url_name("shop-2_b").is_ok());
        for name in ["", "Shop", "a/b", "a b", "é"] {
            assert!(url_name(name).is_err(), "{name}");
        }
    }
}
