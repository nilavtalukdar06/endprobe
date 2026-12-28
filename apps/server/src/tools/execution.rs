use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Map, Value};

use super::environments::new_variables;
use super::registry::{Arguments, Registry};
use super::{adds, destroys, read_only, sends};
use crate::db::{read, write};
use crate::error::Result;
use crate::models::{AuthType, Environment, Id};
use crate::schemas::{
    AuthConfigured, EnvironmentVariables, Params, RequestSpec, ScriptAction, Strings,
    WebSocketScript, optional_strings, strings_schema,
};
use crate::services::apis::get_api;
use crate::services::environments::{ensure_active_environment, upsert_variables};
use crate::services::execution::{auth, extraction, records, runner};
use crate::services::validation::require_name;

#[derive(Clone, Copy, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
enum AuthChoice {
    Bearer,
    ApiKey,
    Basic,
    #[serde(rename = "oauth2")]
    OAuth2,
    Session,
    None,
}

impl AuthChoice {
    fn auth_type(self) -> Option<AuthType> {
        match self {
            AuthChoice::Bearer => Some(AuthType::Bearer),
            AuthChoice::ApiKey => Some(AuthType::ApiKey),
            AuthChoice::Basic => Some(AuthType::Basic),
            AuthChoice::OAuth2 => Some(AuthType::OAuth2),
            AuthChoice::Session => Some(AuthType::Session),
            AuthChoice::None => None,
        }
    }
}

impl Arguments for RequestSpec {}

arguments! {
    struct ExecuteBatch {
        #[schemars(length(min = 1, max = 50))]
        requests: Vec<RequestSpec>,
    }

    struct ConfigureAuth {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        auth_type: AuthChoice,
        #[schemars(description = "bearer: {token, prefix?}. api_key: {key, name?, in?: header|query|cookie}. basic: {username, password}. oauth2 (client credentials): {token_url, client_id, client_secret, scope?, client_auth?: basic|body}. session: {}, for an account that signs in with cookies inside the test. none: {}. Values may use {{variables}}.")]
        credentials: Map<String, Value>,
        #[schemars(description = "Name for another account, such as other_user or admin, to use as auth_as in a request. Leave out for the login that every request uses")]
        name: Option<String>,
    }

    struct SetVariables {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(schema_with = "strings_schema", extend("minProperties" = 1))]
        variables: Strings,
        #[schemars(description = "Mask these values in output; false for plain IDs")]
        #[serde(default = "crate::schemas::yes")]
        secret: bool,
    }

    struct ExtractVariables {
        #[schemars(description = "ID of an executed request")]
        execution_id: Id,
        #[schemars(description = "Variable name to expression: status, headers.<name>, cookies.<name> or body.data.items[0].id")]
        #[schemars(schema_with = "strings_schema")]
        mappings: Strings,
        #[schemars(description = "Mask the values; by default guessed from the names")]
        secret: Option<bool>,
    }

    struct ExecuteWebSocket {
        #[schemars(description = "ws:// or wss:// URL, or a path when api_id is given")]
        url: String,
        #[schemars(description = "Subprotocols to offer the server")]
        #[serde(default)]
        protocols: Vec<String>,
        #[schemars(description = "What to do, in order; empty only connects. The connection is closed at the end")]
        #[serde(default)]
        script: Vec<ScriptAction>,
        #[serde(default)]
        #[schemars(schema_with = "optional_strings")]
        headers: Option<Strings>,
        #[schemars(description = "Query parameters")]
        #[serde(default)]
        params: Option<Params>,
        #[schemars(description = "Use this API's base URL, auth and {{variables}}")]
        #[serde(default)]
        api_id: Option<Id>,
        #[schemars(description = "False connects without configured auth")]
        #[serde(default = "crate::schemas::yes")]
        use_auth: bool,
        #[schemars(description = "Connect as this login from configure_auth in place of the default one")]
        auth_as: Option<String>,
        #[schemars(description = "Limit for the whole conversation")]
        #[schemars(range(min = 1, max = 300_000))]
        #[serde(default = "half_minute")]
        timeout_ms: u64,
    }

    struct OneExecution {
        #[schemars(description = "ID of an executed request")]
        execution_id: Id,
    }
}

fn half_minute() -> u64 {
    30_000
}

fn active_environment(db: &Connection, api_id: Id) -> Result<Environment> {
    ensure_active_environment(db, &get_api(db, api_id)?)
}

pub fn register(tools: &mut Registry) {
    tools.tool(
        "execute_request",
        "Send one HTTP request. Redirects are not followed.",
        sends(),
        |request: RequestSpec| runner::run_request(&request),
    );
    tools.list_tool(
        "execute_batch_requests",
        "Send independent requests in parallel. Order of execution is not guaranteed; results are \
         returned in the order given.",
        sends(),
        |ExecuteBatch { requests }| runner::run_batch(&requests),
    );
    tools.tool(
        "execute_websocket",
        "Open a WebSocket, follow a script of messages to send and to wait for, and close it. The \
         response body lists every message with its time, the replies that met each expect, and \
         the close code. The same protocols and script go in the websocket field of a test step's \
         request.",
        sends(),
        |ExecuteWebSocket {
             url,
             protocols,
             script,
             headers,
             params,
             api_id,
             use_auth,
             auth_as,
             timeout_ms,
         }| {
            let spec = RequestSpec {
                method: "GET".into(),
                url,
                headers,
                params,
                body: Value::Null,
                api_id,
                use_auth,
                auth_as,
                websocket: Some(WebSocketScript { protocols, script }),
            };
            runner::run_within(&spec, Duration::from_millis(timeout_ms))
        },
    );
    tools.tool(
        "configure_auth",
        "Set a login for an API's active environment, replacing the one with the same name. Give a \
         name to add further accounts. Use auth_type \"none\" to remove one.",
        destroys().idempotent(true),
        |ConfigureAuth {
             api_id,
             auth_type,
             credentials,
             name,
         }| {
            let auth_type = auth_type.auth_type();
            let name = match name {
                Some(name) => require_name(&name)?,
                None => auth::DEFAULT.to_string(),
            };
            write(|db| {
                let environment = active_environment(db, api_id)?;
                auth::save_profile(
                    db,
                    &environment,
                    &name,
                    auth_type.map(|kind| (kind, &credentials)),
                )?;
                Ok(AuthConfigured {
                    api_id,
                    environment_id: environment.id,
                    environment: environment.name,
                    name,
                    auth_type: auth_type.map_or("none", AuthType::as_str),
                })
            })
        },
    );
    tools.tool(
        "set_request_variables",
        "Set variables on an API's active environment, for use as {{name}}.",
        adds().idempotent(true),
        |SetVariables {
             api_id,
             variables,
             secret,
         }| {
            write(|db| {
                let environment = active_environment(db, api_id)?;
                upsert_variables(db, environment.id, &new_variables(variables, secret))?;
                EnvironmentVariables::new(db, &environment)
            })
        },
    );
    tools.tool(
        "extract_response_variables",
        "Save values from a response, such as tokens and IDs, as variables of the environment the \
         request used.",
        adds().idempotent(true),
        |ExtractVariables {
             execution_id,
             mappings,
             secret,
         }| {
            write(|db| {
                let environment =
                    extraction::extract_variables(db, execution_id, &mappings, secret)?;
                EnvironmentVariables::new(db, &environment)
            })
        },
    );
    tools.tool(
        "get_execution_details",
        "Get the complete request and response of an execution. Known secrets are masked.",
        read_only(),
        |OneExecution { execution_id }| {
            read(|db| {
                let execution = records::get_execution(db, execution_id)?;
                records::describe_execution(db, execution, None)
            })
        },
    );
}
