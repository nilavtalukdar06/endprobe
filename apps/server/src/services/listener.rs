use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Bytes, Incoming as Body};
use hyper::header::{CONNECTION, HeaderName, HeaderValue};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use crate::db::{self, first};
use crate::error::{Error, Result};
use crate::models::{Listener, Time};
use crate::schemas::Serving;
use crate::services::{emails, mocks, webhooks};
use crate::settings::setting;

const DEFAULT_ADDRESS: &str = "127.0.0.1:4010";
const DEFAULT_SMTP_ADDRESS: &str = "127.0.0.1:1025";
const DEFAULT_URL: &str = "http://localhost:4010";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_CONNECTIONS: usize = 256;
const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
const BODY_TIMEOUT: Duration = Duration::from_secs(30);
const BEAT: Duration = Duration::from_secs(5);
const LONGEST_SILENCE: i64 = 20;

pub struct Incoming {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Incoming {
    pub fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(other, _)| other == name);
        found.map(|(_, value)| value.as_str())
    }

    pub fn query_pairs(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(self.query.as_bytes())
            .into_owned()
            .collect()
    }
}

#[derive(Default)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub delay: Duration,
}

impl Answer {
    pub fn empty(status: u16) -> Self {
        Answer {
            status,
            ..Answer::default()
        }
    }

    pub fn json(status: u16, body: &Value) -> Self {
        Answer {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.to_string().into_bytes(),
            delay: Duration::ZERO,
        }
    }

    pub fn error(status: u16, message: impl Into<String>) -> Self {
        Answer::json(status, &json!({"error": message.into()}))
    }
}

pub fn run() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(listen())
}

async fn listen() -> Result<()> {
    let text = |name| setting(name).map(|value| value.to_string_lossy().into_owned());
    let address = text("ENDPROBE_LISTEN").unwrap_or_else(|| DEFAULT_ADDRESS.into());
    let listener = TcpListener::bind(&address)
        .await
        .map_err(|error| Error::Internal(format!("cannot listen on {address}: {error}")))?;
    let port = listener.local_addr()?.port();
    let url = text("ENDPROBE_PUBLIC_URL").unwrap_or_else(|| format!("http://localhost:{port}"));
    let url = url.trim_end_matches('/').to_string();
    let smtp_port = receive_emails(text("ENDPROBE_SMTP_LISTEN")).await?;
    beat(&url, smtp_port)?;
    println!("Endprobe {VERSION} is serving mocks and webhooks at {url}");
    if let Some(port) = smtp_port {
        println!("It receives emails by SMTP on port {port}");
    }

    tokio::spawn(async move {
        loop {
            tokio::time::sleep(BEAT).await;
            let url = url.clone();
            if let Ok(Err(error)) = tokio::task::spawn_blocking(move || beat(&url, smtp_port)).await
            {
                eprintln!("The listener's state could not be saved: {error}");
            }
        }
    });
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let Ok(slot) = slots.clone().acquire_owned().await else {
            return Ok(());
        };
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(async move {
                    connection(stream).await;
                    drop(slot);
                });
            }
            Err(error) => {
                eprintln!("A connection could not be accepted: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn receive_emails(address: Option<String>) -> Result<Option<u16>> {
    if address.as_deref() == Some("off") {
        return Ok(None);
    }
    let wanted = address.as_deref().unwrap_or(DEFAULT_SMTP_ADDRESS);
    match TcpListener::bind(wanted).await {
        Ok(listener) => {
            let port = listener.local_addr()?.port();
            tokio::spawn(emails::listen(listener));
            Ok(Some(port))
        }
        Err(error) if address.is_none() => {
            eprintln!(
                "Emails are not received, because {wanted} cannot be used: {error}. Set \
                 ENDPROBE_SMTP_LISTEN to another address"
            );
            Ok(None)
        }
        Err(error) => Err(Error::Internal(format!(
            "cannot listen on {wanted}: {error}"
        ))),
    }
}

async fn connection(stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEAD_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service_fn(serve))
        .await;
}

async fn serve(request: Request<Body>) -> std::result::Result<Response<Full<Bytes>>, Infallible> {
    let (head, body) = request.into_parts();
    let body = Limited::new(body, MAX_BODY_BYTES).collect();
    let mut is_read = false;
    let answer = match tokio::time::timeout(BODY_TIMEOUT, body).await {
        Err(_) => Answer::error(408, "The body took too long to arrive"),
        Ok(Err(error)) if error.is::<LengthLimitError>() => {
            Answer::error(413, format!("Bodies can have up to {MAX_BODY_BYTES} bytes"))
        }
        Ok(Err(_)) => Answer::error(400, "The body could not be read"),
        Ok(Ok(body)) => {
            is_read = true;
            let headers = head.headers.iter().map(|(name, value)| {
                let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
                (name.to_string(), value)
            });
            let incoming = Incoming {
                method: head.method.to_string(),
                path: head.uri.path().to_string(),
                query: head.uri.query().unwrap_or_default().to_string(),
                headers: headers.collect(),
                body: body.to_bytes().to_vec(),
            };
            let routed = tokio::task::spawn_blocking(move || route(&incoming)).await;
            routed.unwrap_or_else(|_| Answer::error(500, "Endprobe failed unexpectedly"))
        }
    };
    if !answer.delay.is_zero() {
        tokio::time::sleep(answer.delay).await;
    }
    let mut response = Response::new(Full::new(Bytes::from(answer.body)));
    *response.status_mut() =
        StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in answer.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            response.headers_mut().append(name, value);
        }
    }
    if !is_read {
        let close = HeaderValue::from_static("close");
        response.headers_mut().insert(CONNECTION, close);
    }
    Ok(response)
}

fn route(incoming: &Incoming) -> Answer {
    let mut parts = incoming.path.splitn(4, '/').skip(1);
    let (kind, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let rest = format!("/{}", parts.next().unwrap_or(""));
    let answer = match kind {
        "" | "health" if name.is_empty() => {
            return Answer::json(200, &json!({"status": "ok", "version": VERSION}));
        }
        "mock" if !name.is_empty() => mocks::answer(name, &rest, incoming),
        "hook" if !name.is_empty() => webhooks::receive(name, &rest, incoming),
        _ => {
            return Answer::error(404, "Use /mock/<name>/... or /hook/<name>");
        }
    };
    answer.unwrap_or_else(|error| {
        eprintln!("{} {} broke off: {error}", incoming.method, incoming.path);
        Answer::error(500, error.to_string())
    })
}

fn beat(url: &str, smtp_port: Option<u16>) -> Result<()> {
    db::write(|db| {
        db.execute(
            "INSERT OR REPLACE INTO listeners (id, url, version, seen_at, smtp_port)
             VALUES (1, ?, ?, ?, ?)",
            params![url, VERSION, Time::now(), smtp_port],
        )?;
        Ok(())
    })
}

pub fn base_url(db: &Connection) -> Result<String> {
    let known: Option<Listener> = first(db, "WHERE id = 1", [])?;
    Ok(known.map_or_else(|| DEFAULT_URL.into(), |listener| listener.url))
}

pub fn smtp_address(db: &Connection) -> Result<Option<String>> {
    let known: Option<Listener> = first(db, "WHERE id = 1", [])?;
    let port = known.and_then(|listener| listener.smtp_port);
    Ok(port.map(|port| format!("localhost:{port}")))
}

pub fn in_container() -> bool {
    Path::new("/.dockerenv").exists()
}

fn start_command() -> String {
    if !in_container() {
        let program = std::env::current_exe().unwrap_or_else(|_| "endprobe".into());
        return format!("{} serve", program.display());
    }
    let key = match setting("ENDPROBE_SECRET_KEY") {
        Some(_) => "-e ENDPROBE_SECRET_KEY ",
        None => "",
    };
    format!(
        "docker run -d --name endprobe-serve --restart unless-stopped -p 127.0.0.1:4010:4010 \
         -p 127.0.0.1:1025:1025 -v endprobe-data:/data {key}nilavtalukdar1/endprobe serve"
    )
}

pub fn status(db: &Connection) -> Result<Serving> {
    let known: Option<Listener> = first(db, "WHERE id = 1", [])?;
    let running = known.as_ref().is_some_and(|listener| {
        let silence = Time::now().0 - listener.seen_at.0;
        silence.num_seconds() < LONGEST_SILENCE
    });
    let note = match &known {
        Some(listener) if running && listener.version != VERSION => Some(format!(
            "It runs version {}, but this server is {VERSION}: remove it and start it again",
            listener.version
        )),
        _ if running => None,
        _ => Some(
            "Nothing answers yet: run start_command on the user's computer. If a container named \
             endprobe-serve exists, start that one"
                .into(),
        ),
    };
    Ok(Serving {
        running,
        start_command: (!running).then(start_command),
        note,
    })
}
