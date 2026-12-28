use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::{checks, records};
use crate::compat::text;
use crate::db::{self, first};
use crate::error::Result;
use crate::models::{ApiSpec, Id, MockResponse, MockServer};
use crate::services::background::lock;
use crate::services::checks::contract::{candidate_paths, documented_key, match_operation};
use crate::services::generation::context::spec_base_path;
use crate::services::generation::sampling::sample_response;
use crate::services::listener::{Answer, Incoming};
use crate::services::openapi::{
    Operation, Operations, extract_operations, resolve_refs, response_example,
};
use crate::services::received::{self, Owner};

const STATUS_HEADER: &str = "x-mock-status";
const MAX_CACHED: usize = 50;

pub struct Spec {
    pub id: Id,
    pub document: Value,
    pub operations: Operations,
    base_path: String,
}

static SPECS: Mutex<Option<HashMap<Id, Arc<Spec>>>> = Mutex::new(None);

fn load_spec(db: &Connection, api_id: Id) -> Result<Option<Arc<Spec>>> {
    let newest: Option<Id> = db
        .query_row(
            "SELECT id FROM api_specs WHERE api_id = ? ORDER BY discovered_at DESC LIMIT 1",
            [api_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(newest) = newest else {
        return Ok(None);
    };
    let cached = lock(&SPECS).get_or_insert_default().get(&api_id).cloned();
    if let Some(spec) = cached.filter(|spec| spec.id == newest) {
        return Ok(Some(spec));
    }
    let Some(stored) = first::<ApiSpec>(db, "WHERE id = ?", [newest])? else {
        return Ok(None);
    };
    let spec = Arc::new(Spec {
        id: newest,
        operations: extract_operations(&stored.spec_document),
        base_path: spec_base_path(&stored.spec_document),
        document: stored.spec_document,
    });
    let mut specs = lock(&SPECS);
    let specs = specs.get_or_insert_default();
    if specs.len() >= MAX_CACHED {
        specs.clear();
    }
    specs.insert(api_id, spec.clone());
    Ok(Some(spec))
}

pub fn success_status(operation: &Operation) -> i64 {
    let mut numbers: Vec<i64> = operation
        .response_schema
        .keys()
        .filter_map(|status| status.parse().ok())
        .collect();
    numbers.sort_unstable();
    let is_open = |key: &String| key.eq_ignore_ascii_case("2xx") || key == "default";
    let of_class = |class: i64| numbers.iter().find(|status| **status / 100 == class);
    match (of_class(2), of_class(3)) {
        (Some(status), _) => *status,
        (None, Some(status)) if !operation.response_schema.keys().any(is_open) => *status,
        _ => 200,
    }
}

fn documented(operation: &Operation, status: i64) -> Option<(String, &String, &Value)> {
    let key = documented_key(&operation.response_schema, status)?;
    let content = operation.response_schema[&key]["content"].as_object()?;
    let json = content.iter().find(|(media, _)| media.contains("json"));
    let (media, schema) = json.or_else(|| content.iter().next())?;
    Some((key, media, schema))
}

pub fn sample_body(spec: &Spec, operation: &Operation, status: i64) -> Option<(Value, bool)> {
    let (key, media, schema) = documented(operation, status)?;
    if let Some(example) = response_example(&spec.document, operation, &key, media) {
        return Some((example, true));
    }
    let schema = resolve_refs(&spec.document, schema).0;
    let is_example = schema.get("example").is_some();
    Some((sample_response(&schema), is_example))
}

fn sample(spec: &Spec, operation: &Operation, status: i64) -> Answer {
    let has_no_body = matches!(status, 204 | 205 | 304);
    match sample_body(spec, operation, status) {
        Some((body, _)) if !has_no_body => {
            let media = documented(operation, status).map(|(_, media, _)| media.clone());
            with_body(status as u16, media.as_deref().unwrap_or_default(), &body)
        }
        _ => Answer::empty(status as u16),
    }
}

fn with_body(status: u16, media: &str, body: &Value) -> Answer {
    let media = if media.is_empty() || media.contains('*') {
        "application/json"
    } else {
        media
    };
    let body = if media.contains("json") {
        body.to_string()
    } else {
        text(body)
    };
    Answer {
        status,
        headers: vec![("content-type".into(), media.into())],
        body: body.into_bytes(),
        delay: Duration::ZERO,
    }
}

fn chosen(
    db: &Connection,
    mock: Id,
    method: &str,
    places: [&str; 2],
) -> Result<Option<MockResponse>> {
    let found: Option<MockResponse> = first(
        db,
        "WHERE mock_server_id = ?1 AND method = ?2 AND path IN (?3, ?4)
         AND (times_left IS NULL OR times_left > 0) ORDER BY path = ?3 DESC LIMIT 1",
        params![mock, method, places[0], places[1]],
    )?;
    if let Some(response) = found.as_ref().filter(|found| found.times_left.is_some()) {
        db.execute(
            "UPDATE mock_responses SET times_left = times_left - 1 WHERE id = ?",
            [response.id],
        )?;
    }
    Ok(found)
}

fn from_choice(spec: &Spec, operation: &Operation, choice: MockResponse) -> Answer {
    let own: Vec<(String, String)> = choice
        .headers
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, value)| (name.to_lowercase(), text(value)))
        .collect();
    let mut answer = if choice.has_body {
        let media = own.iter().find(|(name, _)| name == "content-type");
        match (media, &choice.body) {
            (None, Value::String(text)) => {
                with_body(choice.status_code, "text/plain", &text.as_str().into())
            }
            (media, body) => with_body(
                choice.status_code,
                media.map_or("", |(_, media)| media),
                body,
            ),
        }
    } else {
        sample(spec, operation, choice.status_code.into())
    };
    answer
        .headers
        .retain(|(name, _)| !own.iter().any(|(other, _)| other == name));
    answer.headers.extend(own);
    answer.delay = Duration::from_millis(choice.delay_ms.into());
    answer
}

fn refusal(
    operation: &Operation,
    violations: Vec<crate::schemas::Violation>,
) -> (Answer, Vec<String>) {
    let status = if operation.response_schema.contains_key("422") {
        422
    } else {
        400
    };
    let problems = violations
        .iter()
        .map(|violation| format!("{}: {}", violation.location, violation.message))
        .collect();
    let body = json!({
        "error": "The request does not match the API's documentation",
        "problems": violations,
    });
    (Answer::json(status, &body), problems)
}

fn respond(
    db: &Connection,
    mock: &MockServer,
    spec: &Spec,
    rest: &str,
    incoming: &Incoming,
) -> Result<(Answer, Vec<String>)> {
    let refuse = |status, message: String| Ok((Answer::error(status, &message), vec![message]));
    let paths = candidate_paths(rest, &[], &spec.base_path);
    let find = |method: &str| {
        paths.iter().find_map(|path| {
            let path_only = std::slice::from_ref(path);
            match_operation(spec.operations.values(), method, path_only).map(|found| (found, path))
        })
    };
    let head_as_get = || (incoming.method == "HEAD").then(|| find("GET")).flatten();
    let Some((operation, path)) = find(&incoming.method).or_else(head_as_get) else {
        let mut methods: Vec<_> = spec
            .operations
            .values()
            .map(|operation| operation.method.as_str())
            .filter(|method| find(method).is_some())
            .collect();
        methods.sort_unstable();
        methods.dedup();
        if methods.is_empty() {
            return refuse(404, format!("The API has no path {rest}"));
        }
        let allowed = methods.join(", ");
        let message = format!("{rest} takes {allowed}, not {}", incoming.method);
        let mut answer = Answer::error(405, &message);
        answer.headers.push(("allow".into(), allowed));
        return Ok((answer, vec![message]));
    };

    if let Some(choice) = chosen(db, mock.id, &operation.method, [path, &operation.path])? {
        return Ok((from_choice(spec, operation, choice), Vec::new()));
    }
    if let Some(status) = incoming.header(STATUS_HEADER) {
        return match status.parse::<i64>() {
            Ok(status) if (200..600).contains(&status) => {
                Ok((sample(spec, operation, status), Vec::new()))
            }
            _ => refuse(
                400,
                format!("{STATUS_HEADER} must be a status from 200 to 599"),
            ),
        };
    }
    if mock.require_auth
        && let Some(message) = checks::missing_credentials(&spec.document, operation, incoming)
    {
        return refuse(401, message);
    }
    if mock.validate_requests {
        let violations = checks::violations(&spec.document, operation, path, incoming);
        if !violations.is_empty() {
            return Ok(refusal(operation, violations));
        }
    }
    let status = success_status(operation);
    if mock.stateful {
        match records::answer(spec, mock, operation, path, &incoming.body) {
            records::Outcome::Sample => {}
            records::Outcome::Body(body) => {
                let media = documented(operation, status).map(|(_, media, _)| media.as_str());
                let answer = with_body(status as u16, media.unwrap_or_default(), &body);
                return Ok((answer, Vec::new()));
            }
            records::Outcome::NotFound(message) => {
                if documented(operation, 404).is_some()
                    && operation.response_schema.contains_key("404")
                {
                    return Ok((sample(spec, operation, 404), Vec::new()));
                }
                return Ok((Answer::error(404, message), Vec::new()));
            }
        }
    }
    Ok((sample(spec, operation, status), Vec::new()))
}

fn allow_browsers(answer: &mut Answer, incoming: &Incoming) {
    let origin = incoming.header("origin").unwrap_or("*");
    let mut set = |name: &str, value: &str| {
        answer.headers.retain(|(other, _)| other != name);
        answer.headers.push((name.into(), value.into()));
    };
    set("access-control-allow-origin", origin);
    set("vary", "origin");
    if origin != "*" {
        set("access-control-allow-credentials", "true");
        set(
            "access-control-expose-headers",
            "location, link, etag, x-request-id, x-total-count",
        );
    }
}

fn preflight(incoming: &Incoming) -> Option<Answer> {
    let method = incoming.header("access-control-request-method")?;
    if incoming.method != "OPTIONS" {
        return None;
    }
    let mut answer = Answer::empty(204);
    let headers = incoming.header("access-control-request-headers");
    answer.headers = vec![
        ("access-control-allow-methods".into(), method.into()),
        (
            "access-control-allow-headers".into(),
            headers.unwrap_or("*").into(),
        ),
        ("access-control-max-age".into(), "600".into()),
    ];
    Some(answer)
}

pub fn answer(name: &str, rest: &str, incoming: &Incoming) -> Result<Answer> {
    let found = db::read(|db| {
        let mock: Option<MockServer> = first(db, "WHERE name = ?", [name])?;
        Ok(match mock {
            Some(mock) => {
                let spec = load_spec(db, mock.api_id)?;
                spec.map(|spec| (mock, spec))
            }
            None => None,
        })
    })?;
    let Some((mock, spec)) = found else {
        return Ok(Answer::error(
            404,
            format!("There is no mock server '{name}'"),
        ));
    };
    let mut answer = match preflight(incoming) {
        Some(answer) => answer,
        None => db::write(|db| {
            let (answer, problems) = respond(db, &mock, &spec, rest, incoming)?;
            received::store(
                db,
                Owner::Mock(mock.id),
                rest,
                incoming,
                answer.status,
                problems,
            )?;
            Ok(answer)
        })?,
    };
    allow_browsers(&mut answer, incoming);
    Ok(answer)
}
