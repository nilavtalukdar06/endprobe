mod generate;
mod schema;
mod subscribe;

pub use generate::generate_tests;
pub use subscribe::{Subscription, subscribe};

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::compat::{dumps_sorted, head, quoted, text};
use crate::db::{self, first, select};
use crate::error::Result;
use crate::models::{AsJson, GraphqlSchema, Id, Time};
use crate::schemas::{
    GraphqlArgument, GraphqlDiscovery, GraphqlOperation, GraphqlOperations, GraphqlResult,
    RequestSpec, Strings,
};
use crate::services::apis::get_api;
use crate::services::checks::responses::load_response;
use crate::services::execution::prepare::{RequestOptions, prepare_request};
use crate::services::execution::redaction::Redactor;
use crate::services::execution::runner::run_request;
use crate::services::execution::send::{Sending, send_with};
use crate::services::files;
use crate::{bail, tool_error};
use schema::{Kind, Operation, Schema, description, is_required, name, type_text};

const DEFAULT_PATH: &str = "/graphql";
const MAX_SCHEMA_BYTES: usize = 20 * 1024 * 1024;
const MAX_ERRORS: usize = 20;
const MAX_ERROR_LENGTH: usize = 500;

const INTROSPECTION: &str = "query IntrospectionQuery { __schema { \
queryType { name } mutationType { name } subscriptionType { name } types { ...FullType } } } \
fragment FullType on __Type { kind name description \
fields(includeDeprecated: true) { name description args { ...InputValue } type { ...TypeRef } \
isDeprecated } inputFields { ...InputValue } enumValues(includeDeprecated: true) { name } } \
fragment InputValue on __InputValue { name description type { ...TypeRef } defaultValue } \
fragment TypeRef on __Type { kind name ofType { kind name ofType { kind name ofType { kind name \
ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } } } } } }";

fn clean_path(path: &str) -> String {
    let path = path.trim();
    if path.contains("://") {
        return path.to_string();
    }
    format!("/{}", path.trim_start_matches('/'))
}

fn request(api_id: Id, path: &str, body: Value, headers: Option<Strings>) -> RequestSpec {
    RequestSpec {
        auth_as: None,
        websocket: None,
        method: "POST".into(),
        url: path.into(),
        headers,
        params: None,
        body,
        api_id: Some(api_id),
        use_auth: true,
    }
}

fn messages(body: &Value) -> Vec<String> {
    let errors = body["errors"].as_array().into_iter().flatten();
    errors
        .take(MAX_ERRORS)
        .map(|error| match error["message"].as_str() {
            Some(message) => message.to_string(),
            None => text(error),
        })
        .map(|message| head(&message, MAX_ERROR_LENGTH).to_string())
        .collect()
}

fn introspection_of(body: &Value) -> Option<&Value> {
    [&body["data"]["__schema"], &body["__schema"]]
        .into_iter()
        .find(|schema| schema["types"].is_array())
}

pub fn introspect(api_id: Id, path: &str) -> Result<Value> {
    let spec = request(api_id, path, json!({"query": INTROSPECTION}), None);
    let mut prepared = db::read(|db| prepare_request(db, &spec, RequestOptions::default()))?;
    let sending = Sending {
        max_body: MAX_SCHEMA_BYTES,
        ..Sending::default()
    };
    let outcome = send_with(&mut prepared, &sending);
    let redactor = Redactor::new(&prepared.secrets);
    let url = redactor.text(&prepared.url);
    if let Some(error) = &outcome.error {
        bail!("Could not introspect {url}: {}", redactor.text(error));
    }
    if outcome.response.truncated {
        bail!("The schema at {url} is larger than {MAX_SCHEMA_BYTES} bytes");
    }
    let body: Value = serde_json::from_str(&outcome.response.body).unwrap_or_default();
    if let Some(schema) = introspection_of(&body) {
        return Ok(schema.clone());
    }
    let status = outcome.status_code.unwrap_or_default();
    let reasons = match messages(&body) {
        reasons if reasons.is_empty() => String::new(),
        reasons => format!(" ({})", redactor.text(&reasons.join("; "))),
    };
    bail!(
        "{url} did not return a GraphQL schema: HTTP {status}{reasons}. Check the path and the \
         API's auth. If introspection is turned off, give a saved result as introspection_path"
    )
}

pub fn read_introspection(path: &str) -> Result<Value> {
    let file = files::read(path, MAX_SCHEMA_BYTES)?;
    let body: Value = serde_json::from_slice(&file.bytes)
        .map_err(|_| tool_error!("{} is not valid JSON", file.name))?;
    let schema = introspection_of(&body);
    schema.cloned().ok_or_else(|| {
        tool_error!(
            "{} is not a GraphQL introspection result, which has a __schema",
            file.name
        )
    })
}

pub fn store(
    db: &Connection,
    api_id: Id,
    path: &str,
    document: &Value,
) -> Result<GraphqlDiscovery> {
    get_api(db, api_id)?;
    let digest = Sha256::digest(dumps_sorted(document));
    let hash: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let previous: Option<GraphqlSchema> =
        first(db, "WHERE api_id = ? AND path = ?", params![api_id, path])?;
    let changed = previous.is_none_or(|previous| previous.content_hash != hash);
    db.execute(
        "INSERT INTO graphql_schemas
         (id, api_id, path, schema_document, content_hash, discovered_at)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (api_id, path) DO UPDATE SET schema_document = excluded.schema_document,
             content_hash = excluded.content_hash, discovered_at = excluded.discovered_at",
        params![Id::new(), api_id, path, AsJson(document), hash, Time::now()],
    )?;
    let schema = Schema::new(document);
    let count = |kind: Kind| schema.operations(kind).len();
    Ok(GraphqlDiscovery {
        api_id,
        path: path.to_string(),
        query_count: count(Kind::Query),
        mutation_count: count(Kind::Mutation),
        subscription_count: count(Kind::Subscription),
        type_count: schema.type_count(),
        changed,
        notes: Vec::new(),
    })
}

pub fn discover(
    api_id: Id,
    path: Option<&str>,
    introspection_path: Option<&str>,
) -> Result<GraphqlDiscovery> {
    db::read(|db| get_api(db, api_id))?;
    let path = clean_path(path.unwrap_or(DEFAULT_PATH));
    let document = match introspection_path {
        Some(file) => read_introspection(file)?,
        None => introspect(api_id, &path)?,
    };
    db::write(|db| store(db, api_id, &path, &document))
}

fn find_schema(db: &Connection, api_id: Id, path: Option<&str>) -> Result<GraphqlSchema> {
    let api = get_api(db, api_id)?;
    let mut schemas: Vec<GraphqlSchema> = select(db, "WHERE api_id = ? ORDER BY path", [api_id])?;
    if let Some(path) = path.map(clean_path) {
        schemas.retain(|schema| schema.path == path);
    }
    match schemas.len() {
        0 => bail!(
            "No GraphQL schema discovered for API {}; run discover_graphql_schema",
            quoted(&api.name)
        ),
        1 => Ok(schemas.remove(0)),
        _ => {
            let paths: Vec<_> = schemas.into_iter().map(|schema| schema.path).collect();
            bail!(
                "This API has several GraphQL schemas; give a path: {}",
                paths.join(", ")
            )
        }
    }
}

fn describe(schema: &Schema<'_>, operation: &Operation<'_>) -> GraphqlOperation {
    let required: Vec<_> = operation
        .arguments()
        .iter()
        .filter(|argument| is_required(argument))
        .collect();
    GraphqlOperation {
        kind: operation.kind.as_str().into(),
        name: operation.name().into(),
        description: description(operation.field),
        deprecated: operation.field["isDeprecated"] == true,
        arguments: operation
            .arguments()
            .iter()
            .map(|argument| GraphqlArgument {
                name: name(argument).into(),
                kind: type_text(&argument["type"]),
                required: is_required(argument),
                description: description(argument),
            })
            .collect(),
        return_type: type_text(&operation.field["type"]),
        example_query: schema.query(operation, &required),
        example_variables: schema.variables(operation, &required),
    }
}

pub fn list_operations(
    db: &Connection,
    api_id: Id,
    path: Option<&str>,
    search: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<GraphqlOperations> {
    let stored = find_schema(db, api_id, path)?;
    let schema = Schema::new(&stored.schema_document);
    let mut operations = schema.operations(Kind::Query);
    operations.extend(schema.operations(Kind::Mutation));
    operations.extend(schema.operations(Kind::Subscription));
    if let Some(search) = search.map(str::to_lowercase) {
        operations.retain(|operation| {
            let details = description(operation.field).unwrap_or_default();
            format!("{} {} {details}", operation.kind.as_str(), operation.name())
                .to_lowercase()
                .contains(&search)
        });
    }
    Ok(GraphqlOperations {
        path: stored.path.clone(),
        total: operations.len(),
        operations: operations
            .iter()
            .skip(offset)
            .take(limit)
            .map(|operation| describe(&schema, operation))
            .collect(),
    })
}

pub struct Query {
    pub path: Option<String>,
    pub query: String,
    pub variables: Option<Map<String, Value>>,
    pub operation_name: Option<String>,
    pub headers: Option<Strings>,
    pub use_auth: bool,
}

impl Query {
    fn payload(&self) -> Value {
        let mut body = json!({"query": self.query});
        if let Some(variables) = &self.variables {
            body["variables"] = variables.clone().into();
        }
        if let Some(name) = &self.operation_name {
            body["operationName"] = name.as_str().into();
        }
        body
    }
}

fn find_path(db: &Connection, api_id: Id, path: Option<&str>) -> Result<String> {
    get_api(db, api_id)?;
    if let Some(path) = path {
        return Ok(clean_path(path));
    }
    let known: Vec<GraphqlSchema> = select(db, "WHERE api_id = ?", [api_id])?;
    match known.len() {
        0 => Ok(DEFAULT_PATH.to_string()),
        _ => Ok(find_schema(db, api_id, None)?.path),
    }
}

pub fn execute(api_id: Id, query: Query) -> Result<GraphqlResult> {
    let path = db::read(|db| find_path(db, api_id, query.path.as_deref()))?;
    let body = query.payload();
    let spec = RequestSpec {
        auth_as: None,
        use_auth: query.use_auth,
        ..request(api_id, &path, body, query.headers)
    };
    let result = run_request(&spec)?;
    let (errors, has_data) = db::read(|db| {
        let response = load_response(db, result.execution_id)?;
        let body = match result.error {
            Some(_) => None,
            None => response.json().unwrap_or_default(),
        };
        let body = body.unwrap_or_default();
        let shown = response.show(&json!(messages(&body)));
        let errors = shown.as_array().into_iter().flatten().map(text).collect();
        Ok((errors, body.get("data").is_some_and(|data| !data.is_null())))
    })?;
    let errors: Vec<String> = errors;
    Ok(GraphqlResult {
        succeeded: errors.is_empty() && has_data,
        graphql_errors: errors,
        result,
    })
}
