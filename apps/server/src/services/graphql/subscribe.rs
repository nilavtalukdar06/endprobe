use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{Query, find_path, messages};
use crate::compat::text;
use crate::db;
use crate::error::Result;
use crate::models::Id;
use crate::schemas::{
    GraphqlSubscriptionResult, Params, RequestSpec, RequestTemplate, ScriptAction, SideRequest,
    WebSocketScript,
};
use crate::services::checks::responses::load_response;
use crate::services::execution::runner::run_within;
use crate::services::execution::websocket::GRAPHQL_PROTOCOL;

const SETTLE_MS: u64 = 250;
const ID: &str = "1";

pub struct Subscription {
    pub query: Query,
    pub connection_params: Option<Map<String, Value>>,
    pub trigger: Option<SideRequest>,
    pub events: usize,
    pub timeout: Duration,
}

fn expect(wanted: Value, wait: Duration) -> ScriptAction {
    ScriptAction {
        expect: Some(wanted),
        unless: Some(problem()),
        timeout_ms: Some(wait.as_millis() as u64),
        ..ScriptAction::default()
    }
}

fn problem() -> Value {
    json!({"type": "error", "id": ID})
}

pub fn opening(connection_params: Option<Map<String, Value>>, payload: Value) -> Vec<ScriptAction> {
    let mut hello = json!({"type": "connection_init"});
    if let Some(params) = connection_params {
        hello["payload"] = params.into();
    }
    let say = |message: Value| ScriptAction {
        send: Some(message),
        ..ScriptAction::default()
    };
    vec![
        say(hello),
        ScriptAction {
            expect: Some(json!({"type": "connection_ack"})),
            ..ScriptAction::default()
        },
        say(json!({"id": ID, "type": "subscribe", "payload": payload})),
    ]
}

pub fn accepted(wait_ms: u64) -> ScriptAction {
    ScriptAction {
        expect_none: Some(problem()),
        timeout_ms: Some(wait_ms),
        ..ScriptAction::default()
    }
}

pub fn refused() -> ScriptAction {
    ScriptAction {
        expect: Some(problem()),
        ..ScriptAction::default()
    }
}

pub fn template(path: &str, script: Vec<ScriptAction>) -> RequestTemplate {
    RequestTemplate {
        auth_as: None,
        method: "GET".into(),
        url: path.into(),
        headers: Map::new(),
        params: Params::default(),
        body: Value::Null,
        use_auth: true,
        websocket: Some(WebSocketScript {
            protocols: vec![GRAPHQL_PROTOCOL.into()],
            script,
        }),
    }
}

pub fn subscribe(api_id: Id, subscription: Subscription) -> Result<GraphqlSubscriptionResult> {
    let Subscription {
        query,
        connection_params,
        trigger,
        events,
        timeout,
    } = subscription;
    let path = db::read(|db| find_path(db, api_id, query.path.as_deref()))?;
    let mut script = opening(connection_params, query.payload());
    if let Some(trigger) = trigger {
        script.push(accepted(SETTLE_MS));
        script.push(ScriptAction {
            request: Some(trigger),
            ..ScriptAction::default()
        });
    }
    let next = json!({"type": "next", "id": ID});
    script.extend((0..events).map(|_| expect(next.clone(), timeout)));

    let request = RequestTemplate {
        auth_as: None,
        headers: query.headers.unwrap_or_default(),
        use_auth: query.use_auth,
        ..template(&path, script)
    };
    let spec = RequestSpec {
        auth_as: None,
        method: request.method.clone(),
        url: request.url.clone(),
        headers: Some(request.headers.clone()),
        params: None,
        body: Value::Null,
        api_id: Some(api_id),
        use_auth: request.use_auth,
        websocket: request.websocket.clone(),
    };
    let result = run_within(&spec, timeout)?;
    let (received, errors) = db::read(|db| {
        let response = load_response(db, result.execution_id)?;
        let body = response.json().unwrap_or_default().unwrap_or_default();
        let mut received = Vec::new();
        let mut errors = Vec::new();
        for message in body["messages"].as_array().into_iter().flatten() {
            let data = &message["data"];
            if message["from"] != "server" || data["id"] != ID {
                continue;
            }
            let payload = &data["payload"];
            if data["type"] == "next" {
                received.push(payload.clone());
                errors.extend(messages(payload));
            } else if data["type"] == "error" {
                errors.extend(messages(&json!({"errors": payload})));
            }
        }
        let shown = response.show(&json!({"events": received, "errors": errors}));
        let errors = shown["errors"].as_array().into_iter().flatten().map(text);
        let received = shown["events"].as_array().cloned().unwrap_or_default();
        Ok((received, errors.collect::<Vec<_>>()))
    })?;
    Ok(GraphqlSubscriptionResult {
        succeeded: result.error.is_none() && result.status_code == Some(101) && errors.is_empty(),
        graphql_errors: errors,
        events: received,
        test_request: request,
        result,
    })
}
