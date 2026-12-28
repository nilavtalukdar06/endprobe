use std::pin::pin;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::future::{Either, select};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{CONNECTION, HeaderMap, UPGRADE};
use reqwest::{Client, Response, StatusCode, Upgraded};
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use tokio::time::{Instant, timeout_at};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Error as SocketError;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};

use super::Variables;
use super::prepare::{PreparedRequest, RequestOptions, prepare_request};
use super::send::{Outcome, Sending, exchange_http};
use super::templating::substitute;
use crate::compat::{dumps, equal, length, shorten, text};
use crate::error::Result;
use crate::models::{Environment, Id};
use crate::schemas::{RequestSpec, ScriptAction, SideRequest, WebSocketScript};
use crate::services::http::NetworkError;
use crate::{bail, tool_error};

pub const GRAPHQL_PROTOCOL: &str = "graphql-transport-ws";

const MAX_ACTIONS: usize = 200;
const MAX_MESSAGES: usize = 1_000;
const MAX_ANSWER: usize = 2_000;
const MAX_PATTERN: usize = 200;
const WAIT: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_secs(1);
const CLOSING: Duration = Duration::from_secs(1);
const NO_CLOSE_FRAME: u16 = 1006;
const NO_CLOSE_CODE: u16 = 1005;
const OWN_HEADERS: [&str; 6] = [
    "connection",
    "upgrade",
    "sec-websocket-key",
    "sec-websocket-version",
    "sec-websocket-protocol",
    "sec-websocket-extensions",
];

type Exchanged<T> = std::result::Result<T, NetworkError>;

pub struct Conversation {
    protocols: Vec<String>,
    actions: Vec<Action>,
}

struct Action {
    kind: Kind,
    timeout: Option<Duration>,
}

enum Kind {
    Send {
        message: Message,
        shown: Value,
    },
    Request(Box<PreparedRequest>),
    Expect {
        wanted: Value,
        unless: Option<Value>,
    },
    ExpectNone(Value),
    ExpectClose,
}

#[derive(Default)]
pub struct Timing {
    pub connect_ms: f64,
    pub reply_ms: Vec<f64>,
}

pub fn check(script: &WebSocketScript, method: &str, body: &Value) -> Result<()> {
    if !method.trim().eq_ignore_ascii_case("GET") {
        bail!("A WebSocket is opened with method GET");
    }
    if !body.is_null() {
        bail!("A WebSocket has no request body; use send in its script");
    }
    let is_token =
        |name: &String| !name.is_empty() && name.chars().all(|c| c.is_ascii_graphic() && c != ',');
    if !script.protocols.iter().all(is_token) {
        bail!("A WebSocket subprotocol is a single word, such as graphql-transport-ws");
    }
    if script.script.len() > MAX_ACTIONS {
        bail!("A WebSocket script can have at most {MAX_ACTIONS} actions");
    }
    for (number, action) in (1..).zip(&script.script) {
        let given = [
            action.send.is_some(),
            action.send_base64.is_some(),
            action.request.is_some(),
            action.expect.is_some(),
            action.expect_none.is_some(),
            action.expect_close == Some(true),
        ];
        if given.iter().filter(|given| **given).count() != 1 {
            bail!(
                "Script action {number} needs exactly one of send, send_base64, request, expect, \
                 expect_none and expect_close: true"
            );
        }
        if action.unless.is_some() && action.expect.is_none() {
            bail!("Script action {number}: unless goes with expect");
        }
    }
    Ok(())
}

pub fn check_headers<'a>(names: impl IntoIterator<Item = &'a String>) -> Result<()> {
    for name in names {
        if OWN_HEADERS.contains(&name.to_lowercase().as_str()) {
            bail!("{name} is set by Endprobe for a WebSocket; use protocols for subprotocols");
        }
    }
    Ok(())
}

pub fn to_http(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    match scheme.to_lowercase().as_str() {
        "ws" => Some(format!("http://{rest}")),
        "wss" => Some(format!("https://{rest}")),
        _ => None,
    }
}

pub fn to_websocket(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => format!("wss://{rest}"),
        Some((_, rest)) => format!("ws://{rest}"),
        None => url.to_string(),
    }
}

pub struct Context<'a> {
    pub api_id: Option<Id>,
    pub environment: Option<&'a Environment>,
    pub variables: &'a Variables,
}

pub fn plan(
    db: &Connection,
    script: &WebSocketScript,
    context: &Context<'_>,
) -> Result<(Conversation, Value)> {
    let fill = |value: &Value| match context.api_id {
        Some(_) => substitute(value, context.variables),
        None => Ok(value.clone()),
    };
    let mut actions = Vec::new();
    let mut shown = Vec::new();
    for action in &script.script {
        let mut spoken = action.clone();
        let request = spoken.request.take();
        let filled = fill(&serde_json::to_value(&spoken)?)?;
        let spoken: ScriptAction = serde_json::from_value(filled)
            .map_err(|error| tool_error!("The script is not valid: {error}"))?;
        shown.push(serde_json::to_value(ScriptAction {
            request: request.clone(),
            ..spoken.clone()
        })?);
        actions.push(Action {
            timeout: spoken.timeout_ms.map(Duration::from_millis),
            kind: match request {
                Some(request) => Kind::Request(Box::new(side_request(db, request, context)?)),
                None => kind(spoken)?,
            },
        });
    }
    let protocols: Vec<String> = serde_json::from_value(fill(&json!(script.protocols))?)?;
    let mut body = Map::new();
    if !protocols.is_empty() {
        body.insert("protocols".into(), json!(protocols));
    }
    body.insert("script".into(), shown.into());
    Ok((Conversation { protocols, actions }, body.into()))
}

fn kind(action: ScriptAction) -> Result<Kind> {
    if let Some(encoded) = action.send_base64 {
        let bytes = BASE64
            .decode(encoded.trim())
            .map_err(|error| tool_error!("send_base64 is not valid base64: {error}"))?;
        return Ok(Kind::Send {
            shown: binary(&bytes),
            message: Message::binary(bytes),
        });
    }
    if let Some(data) = action.send {
        let written = match &data {
            Value::String(text) => text.clone(),
            data => dumps(data),
        };
        return Ok(Kind::Send {
            shown: parse(&written),
            message: Message::text(written),
        });
    }
    if let Some(wanted) = action.expect {
        let unless = action.unless;
        return Ok(Kind::Expect { wanted, unless });
    }
    Ok(match action.expect_none {
        Some(unwanted) => Kind::ExpectNone(unwanted),
        None if action.expect_close == Some(true) => Kind::ExpectClose,
        None => bail!("A variable made a script action null"),
    })
}

fn side_request(
    db: &Connection,
    request: SideRequest,
    context: &Context<'_>,
) -> Result<PreparedRequest> {
    let spec = RequestSpec {
        auth_as: None,
        method: request.method,
        url: request.url,
        headers: Some(request.headers),
        params: Some(request.params),
        body: request.body,
        api_id: context.api_id,
        use_auth: request.use_auth,
        websocket: None,
    };
    let options = RequestOptions {
        environment: context.environment.cloned(),
        overrides: Some(context.variables),
    };
    prepare_request(db, &spec, options)
}

impl Conversation {
    pub fn requests(&self) -> impl Iterator<Item = &PreparedRequest> {
        self.actions.iter().filter_map(|action| match &action.kind {
            Kind::Request(request) => Some(&**request),
            _ => None,
        })
    }

    pub fn requests_mut(&mut self) -> impl Iterator<Item = &mut PreparedRequest> {
        self.actions
            .iter_mut()
            .filter_map(|action| match &mut action.kind {
                Kind::Request(request) => Some(&mut **request),
                _ => None,
            })
    }

    pub fn open(&self, headers: &mut HeaderMap) -> Exchanged<String> {
        let key = generate_key();
        let mut set = |name: &'static str, value: &str| {
            let value = value.parse().map_err(|_| {
                NetworkError::new("LocalProtocolError", format!("Illegal value for {name}"))
            })?;
            headers.insert(name, value);
            Ok::<_, NetworkError>(())
        };
        set("connection", "Upgrade")?;
        set("upgrade", "websocket")?;
        set("sec-websocket-version", "13")?;
        set("sec-websocket-key", &key)?;
        if !self.protocols.is_empty() {
            set("sec-websocket-protocol", &self.protocols.join(", "))?;
        }
        Ok(key)
    }

    fn accept(&self, response: &Response, key: &str) -> Exchanged<Option<String>> {
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
        let refuse = |detail: String| Err(NetworkError::new("HandshakeError", detail));
        if response.status() != StatusCode::SWITCHING_PROTOCOLS {
            let status = response.status().as_u16();
            return refuse(format!(
                "the server answered HTTP {status} instead of opening a WebSocket"
            ));
        }
        let has = |name: &str, wanted: &str| {
            header(name).is_some_and(|value| {
                let mut parts = value.split(',');
                parts.any(|part| part.trim().eq_ignore_ascii_case(wanted))
            })
        };
        if !has(UPGRADE.as_str(), "websocket") || !has(CONNECTION.as_str(), "upgrade") {
            return refuse("the server switched to something other than a WebSocket".into());
        }
        if header("sec-websocket-accept") != Some(&derive_accept_key(key.as_bytes())) {
            return refuse("the server's Sec-WebSocket-Accept header is wrong".into());
        }
        let chosen = header("sec-websocket-protocol").map(str::to_string);
        if let Some(chosen) = &chosen
            && !self.protocols.contains(chosen)
        {
            return refuse(format!(
                "the server chose the subprotocol {chosen}, which was not offered"
            ));
        }
        Ok(chosen)
    }

    pub async fn hold(
        &self,
        response: Response,
        key: &str,
        started: std::time::Instant,
        client: &Client,
        sending: &Sending<'_>,
        outcome: &mut Outcome,
    ) -> Exchanged<()> {
        let protocol = self.accept(&response, key)?;
        let connect_ms = started.elapsed().as_secs_f64() * 1000.0;
        let limits = WebSocketConfig::default()
            .max_message_size(Some(sending.max_body))
            .max_frame_size(Some(sending.max_body))
            .read_buffer_size(8 * 1024);
        let stream = response.upgrade().await?;
        let mut talk = Talk {
            socket: WebSocketStream::from_raw_socket(stream, Role::Client, Some(limits)).await,
            answers_pings: protocol.as_deref() == Some(GRAPHQL_PROTOCOL),
            started: started.into(),
            deadline: Instant::from_std(started) + sending.timeout,
            timeout: sending.timeout,
            max_size: sending.max_body,
            size: 0,
            truncated: false,
            messages: Vec::new(),
            waiting: Vec::new(),
            replies: Vec::new(),
            reply_ms: Vec::new(),
            asked: Instant::now(),
            closed: None,
        };
        let result = talk.follow(&self.actions, client, sending).await;
        outcome.latency_ms = Some(started.elapsed().as_secs_f64() * 1000.0);

        let closed_by = if talk.closed.is_some() {
            "server"
        } else {
            talk.close().await;
            "client"
        };
        let (code, reason) = talk.closed.take().unzip();
        let body = json!({
            "protocol": protocol,
            "replies": talk.replies,
            "messages": talk.messages,
            "closed_by": closed_by,
            "close_code": code,
            "close_reason": reason,
        });
        outcome.response.body = dumps(&body);
        outcome.response.truncated = talk.truncated;
        outcome.conversation = Some(Timing {
            connect_ms,
            reply_ms: talk.reply_ms,
        });
        result
    }
}

struct Talk {
    socket: WebSocketStream<Upgraded>,
    answers_pings: bool,
    started: Instant,
    deadline: Instant,
    timeout: Duration,
    max_size: usize,
    size: usize,
    truncated: bool,
    messages: Vec<Value>,
    waiting: Vec<Value>,
    replies: Vec<Value>,
    reply_ms: Vec<f64>,
    asked: Instant,
    closed: Option<(u16, String)>,
}

type Received = Option<std::result::Result<Message, SocketError>>;

impl Talk {
    async fn follow(
        &mut self,
        actions: &[Action],
        client: &Client,
        sending: &Sending<'_>,
    ) -> Exchanged<()> {
        for action in actions {
            match &action.kind {
                Kind::Send { message, shown } => self.send(message.clone(), shown.clone()).await?,
                Kind::Request(request) => self.request(request, client, sending).await?,
                Kind::Expect { wanted, unless } => {
                    let wait = action.timeout.unwrap_or(WAIT);
                    self.expect(wanted, unless.as_ref(), wait).await?;
                }
                Kind::ExpectNone(unwanted) => {
                    let wait = action.timeout.unwrap_or(QUIET);
                    self.expect_none(unwanted, wait).await?;
                }
                Kind::ExpectClose => self.expect_close(action.timeout.unwrap_or(WAIT)).await?,
            }
        }
        Ok(())
    }

    fn note(&mut self, from: &str, data: Value, size: usize) {
        self.size += size;
        if self.size > self.max_size || self.messages.len() >= MAX_MESSAGES {
            self.truncated = true;
            return;
        }
        let at_ms = self.started.elapsed().as_millis() as u64;
        self.messages
            .push(json!({"from": from, "at_ms": at_ms, "data": data}));
    }

    fn end(&self, wait: Duration) -> (Instant, String) {
        let end = Instant::now() + wait;
        if end > self.deadline {
            let whole = self.timeout.as_millis();
            return (
                self.deadline,
                format!("before the timeout of {whole} ms for the whole conversation"),
            );
        }
        (end, format!("within {} ms", wait.as_millis()))
    }

    async fn send(&mut self, message: Message, shown: Value) -> Exchanged<()> {
        if self.closed.is_some() {
            return Err(self.closed_early("the script had sent everything"));
        }
        let size = message.len();
        self.asked = Instant::now();
        let sent = timeout_at(self.deadline, self.socket.send(message)).await;
        match sent {
            Err(_) => return Err(NetworkError::new("WriteTimeout", "timed out")),
            Ok(Err(_)) => {
                self.wait_for_close(Instant::now() + CLOSING).await?;
                self.closed
                    .get_or_insert_with(|| (NO_CLOSE_FRAME, String::new()));
                return Err(self.closed_early("the script had sent everything"));
            }
            Ok(Ok(())) => self.note("client", shown, size),
        }
        Ok(())
    }

    async fn request(
        &mut self,
        request: &PreparedRequest,
        client: &Client,
        sending: &Sending<'_>,
    ) -> Exchanged<()> {
        let label = format!("{} {}", request.method, request.url);
        self.asked = Instant::now();
        let mut outcome = Outcome::default();
        let sent = {
            let deadline = self.deadline;
            let exchange = exchange_http(request, client, sending, &mut outcome);
            let mut exchange = pin!(timeout_at(deadline, exchange));
            loop {
                if self.closed.is_some() {
                    break exchange.await;
                }
                let received = match select(exchange.as_mut(), self.socket.next()).await {
                    Either::Left((sent, _)) => break sent,
                    Either::Right((received, _)) => received,
                };
                if let Some(data) = self.receive(received).await? {
                    self.keep(data);
                }
            }
        };
        let failed = |detail: String| {
            Err(NetworkError::new(
                "RequestFailed",
                format!("{label}: {detail}"),
            ))
        };
        match sent {
            Err(_) => return failed("timed out".into()),
            Ok(Err(error)) => return failed(error.to_string()),
            Ok(Ok(())) => {}
        }
        let body = &outcome.response.body;
        let data: Value = if length(body) > MAX_ANSWER {
            format!("<{} bytes>", body.len()).into()
        } else {
            serde_json::from_str(body).unwrap_or_else(|_| body.as_str().into())
        };
        let status = outcome.status_code.unwrap_or_default();
        let size = body.len().min(MAX_ANSWER);
        self.note(
            "request",
            json!({"request": label, "status": status, "body": data}),
            size,
        );
        if status >= 400 {
            return failed(format!("HTTP {status}"));
        }
        Ok(())
    }

    fn keep(&mut self, data: Value) {
        if !self.truncated {
            self.waiting.push(data);
        }
    }

    async fn receive(&mut self, received: Received) -> Exchanged<Option<Value>> {
        let (data, size) = match received {
            None
            | Some(Err(
                SocketError::ConnectionClosed
                | SocketError::AlreadyClosed
                | SocketError::Io(_)
                | SocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake),
            )) => {
                self.closed
                    .get_or_insert_with(|| (NO_CLOSE_FRAME, String::new()));
                return Ok(None);
            }
            Some(Err(SocketError::Capacity(_))) => {
                let detail = format!("a message is larger than {} bytes", self.max_size);
                return Err(NetworkError::new("MessageTooLarge", detail));
            }
            Some(Err(error)) => {
                return Err(NetworkError::new("RemoteProtocolError", error.to_string()));
            }
            Some(Ok(Message::Close(frame))) => {
                self.closed = Some(match frame {
                    Some(CloseFrame { code, reason }) => (code.into(), reason.to_string()),
                    None => (NO_CLOSE_CODE, String::new()),
                });
                return Ok(None);
            }
            Some(Ok(Message::Text(text))) => (parse(&text), text.len()),
            Some(Ok(Message::Binary(bytes))) => (binary(&bytes), bytes.len()),
            Some(Ok(_)) => return Ok(None),
        };
        self.note("server", data.clone(), size);
        if self.answers_pings && data["type"] == "ping" {
            let pong = json!({"type": "pong"});
            let sent = self.socket.send(Message::text(pong.to_string()));
            if let Ok(Ok(())) = timeout_at(self.deadline, sent).await {
                self.note("client", pong, 0);
            }
            return Ok(None);
        }
        Ok(Some(data))
    }

    async fn next(&mut self, end: Instant) -> Exchanged<Next> {
        if self.closed.is_some() {
            return Ok(Next::Closed);
        }
        match timeout_at(end, self.socket.next()).await {
            Err(_) => Ok(Next::TimedOut),
            Ok(received) => Ok(self
                .receive(received)
                .await?
                .map_or(Next::Nothing, Next::Message)),
        }
    }

    async fn expect(
        &mut self,
        wanted: &Value,
        unless: Option<&Value>,
        wait: Duration,
    ) -> Exchanged<()> {
        let (end, limit) = self.end(wait);
        let is_bad = |data: &Value| unless.is_some_and(|unless| matches(unless, data));
        let early = self
            .waiting
            .iter()
            .position(|data| matches(wanted, data) || is_bad(data));
        if let Some(index) = early {
            let data = self.waiting.remove(index);
            return self.answer(wanted, unless, data);
        }
        loop {
            match self.next(end).await? {
                Next::Message(data) if matches(wanted, &data) || is_bad(&data) => {
                    return self.answer(wanted, unless, data);
                }
                Next::Message(data) => self.keep(data),
                Next::Nothing => {}
                Next::TimedOut => {
                    return Err(NetworkError::new(
                        "MessageTimeout",
                        format!("no message matching {} arrived {limit}", shown(wanted)),
                    ));
                }
                Next::Closed => {
                    let what = format!("a message matching {} arrived", shown(wanted));
                    return Err(self.closed_early(&what));
                }
            }
        }
    }

    fn answer(&mut self, wanted: &Value, unless: Option<&Value>, data: Value) -> Exchanged<()> {
        if let Some(unless) = unless
            && !matches(wanted, &data)
        {
            return Err(NetworkError::new(
                "UnexpectedMessage",
                format!(
                    "a message matching {} arrived before one matching {}",
                    shown(unless),
                    shown(wanted)
                ),
            ));
        }
        self.reply_ms
            .push(self.asked.elapsed().as_secs_f64() * 1000.0);
        self.replies.push(data);
        Ok(())
    }

    async fn expect_none(&mut self, unwanted: &Value, wait: Duration) -> Exchanged<()> {
        let (end, _) = self.end(wait);
        let mut found = self.waiting.iter().any(|data| matches(unwanted, data));
        while !found {
            match self.next(end).await? {
                Next::Message(data) => {
                    found = matches(unwanted, &data);
                    self.keep(data);
                }
                Next::Nothing => {}
                Next::TimedOut => return Ok(()),
                Next::Closed => {
                    let what = format!("the wait for no {} was over", shown(unwanted));
                    return Err(self.closed_early(&what));
                }
            }
        }
        Err(NetworkError::new(
            "UnexpectedMessage",
            format!(
                "a message matching {} arrived, but none should",
                shown(unwanted)
            ),
        ))
    }

    async fn wait_for_close(&mut self, end: Instant) -> Exchanged<bool> {
        loop {
            match self.next(end).await? {
                Next::Closed => return Ok(true),
                Next::TimedOut => return Ok(false),
                Next::Message(data) => self.keep(data),
                Next::Nothing => {}
            }
        }
    }

    async fn expect_close(&mut self, wait: Duration) -> Exchanged<()> {
        let (end, limit) = self.end(wait);
        if self.wait_for_close(end).await? {
            return Ok(());
        }
        Err(NetworkError::new(
            "MessageTimeout",
            format!("the server did not close the connection {limit}"),
        ))
    }

    async fn close(&mut self) {
        let normal = CloseFrame {
            code: CloseCode::Normal,
            reason: "".into(),
        };
        let end = Instant::now() + CLOSING;
        if let Ok(Ok(())) = timeout_at(end, self.socket.close(Some(normal))).await {
            while let Ok(Some(Ok(message))) = timeout_at(end, self.socket.next()).await {
                if let Message::Close(frame) = message {
                    self.closed = Some(match frame {
                        Some(frame) => (frame.code.into(), frame.reason.to_string()),
                        None => (NO_CLOSE_CODE, String::new()),
                    });
                    break;
                }
            }
        }
    }

    fn closed_early(&self, what: &str) -> NetworkError {
        let (code, reason) = self.closed.clone().unwrap_or_default();
        let reason = match reason.is_empty() {
            true => String::new(),
            false => format!(", {reason}"),
        };
        NetworkError::new(
            "ConnectionClosed",
            format!("the server closed the connection (code {code}{reason}) before {what}"),
        )
    }
}

enum Next {
    Message(Value),
    Nothing,
    TimedOut,
    Closed,
}

fn parse(written: &str) -> Value {
    if written.trim_start().starts_with(['{', '[']) {
        return serde_json::from_str(written).unwrap_or_else(|_| written.into());
    }
    written.into()
}

fn binary(bytes: &[u8]) -> Value {
    json!({"base64": BASE64.encode(bytes)})
}

fn shown(pattern: &Value) -> String {
    text(&shorten(dumps(pattern).into(), MAX_PATTERN))
}

fn matches(wanted: &Value, data: &Value) -> bool {
    match (wanted, data) {
        (Value::Object(wanted), Value::Object(data)) => wanted
            .iter()
            .all(|(name, wanted)| data.get(name).is_some_and(|value| matches(wanted, value))),
        (Value::Array(wanted), Value::Array(data)) => {
            wanted.len() == data.len() && wanted.iter().zip(data).all(|(w, d)| matches(w, d))
        }
        _ => equal(wanted, data),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_matched_by_the_given_fields() {
        let data = json!({"type": "paid", "order": {"id": 7, "items": [{"n": 1, "x": 2}]}});
        for (wanted, expected) in [
            (json!({}), true),
            (json!({"type": "paid"}), true),
            (json!({"order": {"id": 7.0}}), true),
            (json!({"order": {"items": [{"n": 1}]}}), true),
            (json!({"order": {"items": []}}), false),
            (json!({"type": "sent"}), false),
            (json!({"missing": null}), false),
            (json!("paid"), false),
        ] {
            assert_eq!(matches(&wanted, &data), expected, "{wanted}");
        }
        assert!(matches(&json!("hello"), &parse("hello")));
        assert!(matches(&json!("42"), &parse("42")));
        assert!(!matches(&json!({}), &parse("[1]")));
    }

    #[test]
    fn addresses_are_converted() {
        assert_eq!(to_http("ws://a.test/x").unwrap(), "http://a.test/x");
        assert_eq!(to_http("WSS://a.test").unwrap(), "https://a.test");
        assert_eq!(to_http("http://a.test"), None);
        assert_eq!(to_http("/chat"), None);
        assert_eq!(to_websocket("https://a.test/x"), "wss://a.test/x");
        assert_eq!(to_websocket("http://a.test/x"), "ws://a.test/x");
    }

    #[test]
    fn scripts_are_checked() {
        let problem = |script: Value| {
            let script: WebSocketScript = serde_json::from_value(script).unwrap();
            check(&script, "GET", &Value::Null)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default()
        };
        assert_eq!(problem(json!({})), "");
        assert_eq!(
            problem(json!({"protocols": ["a"], "script": [{"send": "x"}, {"expect": {}}]})),
            ""
        );
        for script in [
            json!([{}]),
            json!([{"send": "a"}, {"send": "a", "expect": {}}]),
            json!([{"expect_close": false}]),
            json!([{"timeout_ms": 5}]),
        ] {
            let found = problem(json!({"script": script}));
            assert!(found.contains("needs exactly one of"), "{found}");
        }
        assert!(problem(json!({"script": [{"send": 1, "unless": {}}]})).contains("unless"));
        assert!(problem(json!({"protocols": ["a b"]})).contains("single word"));
        let empty = WebSocketScript::default();
        assert!(check(&empty, "POST", &Value::Null).is_err());
        assert!(check(&empty, "get", &json!({})).is_err());
    }
}
