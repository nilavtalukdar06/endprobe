use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Map, Value, json};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};
use tokio_tungstenite::tungstenite::{Message, WebSocket};
use url::form_urlencoded;

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Map<String, Value>,
    pub body: String,
    pub raw: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(Value::as_str)
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    pub fn query_lists(&self) -> Value {
        let mut lists = json!({});
        for (name, value) in &self.query {
            if lists[name].is_null() {
                lists[name] = json!([]);
            }
            lists[name].as_array_mut().unwrap().push(json!(value));
        }
        lists
    }

    fn read(stream: &TcpStream) -> Option<Request> {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let mut parts = line.split(' ');
        let (method, target) = (parts.next()?.to_string(), parts.next()?);
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut headers = Map::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            let Some((name, value)) = line.trim_end().split_once(':') else {
                break;
            };
            headers.insert(name.to_lowercase(), json!(value.trim()));
        }
        let length = headers
            .get("content-length")
            .and_then(Value::as_str)
            .map_or(0, |length| length.parse().unwrap());
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        Some(Request {
            method,
            path: path.to_string(),
            query: pairs(query),
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
            raw: body,
        })
    }
}

pub fn pairs(encoded: &str) -> Vec<(String, String)> {
    form_urlencoded::parse(encoded.as_bytes())
        .into_owned()
        .collect()
}

pub struct Socket(WebSocket<TcpStream>);

impl Socket {
    pub fn send(&mut self, message: Value) {
        let text = match message {
            Value::String(text) => text,
            other => other.to_string(),
        };
        let _ = self.0.send(Message::text(text));
    }

    pub fn send_bytes(&mut self, bytes: &[u8]) {
        let _ = self.0.send(Message::binary(bytes.to_vec()));
    }

    pub fn read(&mut self) -> Option<Message> {
        self.0.read().ok()
    }

    pub fn read_json(&mut self) -> Option<Value> {
        loop {
            match self.0.read().ok()? {
                Message::Text(text) => return serde_json::from_str(&text).ok(),
                Message::Close(_) => return None,
                _ => {}
            }
        }
    }

    pub fn close(&mut self, code: u16, reason: &str) {
        let reason = reason.to_string().into();
        let _ = self.0.close(Some(CloseFrame {
            code: code.into(),
            reason,
        }));
        while self.0.read().is_ok() {}
    }
}

type Talk = Box<dyn FnOnce(Socket) + Send>;

pub struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    talk: Option<Talk>,
}

impl Response {
    pub fn new(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Response {
        Response {
            status,
            headers: vec![("Content-Type".into(), content_type.into())],
            body: body.into(),
            talk: None,
        }
    }

    pub fn json(status: u16, body: Value) -> Response {
        Response::new(status, "application/json", body.to_string())
    }

    pub fn empty(status: u16) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            talk: None,
        }
    }

    pub fn websocket(request: &Request, talk: impl FnOnce(Socket) + Send + 'static) -> Response {
        let key = request.header("sec-websocket-key").unwrap_or_default();
        let mut response = Response::empty(101)
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Accept", &derive_accept_key(key.as_bytes()));
        response.talk = Some(Box::new(talk));
        response
    }

    pub fn header(mut self, name: &str, value: &str) -> Response {
        self.headers.push((name.into(), value.into()));
        self
    }

    fn write(&self, mut stream: &TcpStream, keep_alive: bool) -> std::io::Result<()> {
        let connection = if self.status == 101 {
            "Upgrade"
        } else if keep_alive {
            "keep-alive"
        } else {
            "close"
        };
        let mut head = format!(
            "HTTP/1.1 {} Mock\r\nConnection: {connection}\r\n",
            self.status
        );
        for (name, value) in &self.headers {
            head += &format!("{name}: {value}\r\n");
        }
        if self.status != 204 && self.status != 101 {
            head += &format!("Content-Length: {}\r\n", self.body.len());
        }
        stream.write_all(head.as_bytes())?;
        stream.write_all(b"\r\n")?;
        stream.write_all(&self.body)
    }
}

pub struct Mock {
    pub url: String,
    log: Arc<Mutex<Vec<Request>>>,
    connections: Arc<AtomicUsize>,
}

impl Mock {
    pub fn start(handler: impl Fn(&Request) -> Response + Send + Sync + 'static) -> Mock {
        Mock::serve(false, handler)
    }

    pub fn keep_alive(handler: impl Fn(&Request) -> Response + Send + Sync + 'static) -> Mock {
        Mock::serve(true, handler)
    }

    fn serve(
        keep_alive: bool,
        handler: impl Fn(&Request) -> Response + Send + Sync + 'static,
    ) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let (handler, requests) = (Arc::new(handler), log.clone());
        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = connections.clone();
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                accepted.fetch_add(1, Ordering::SeqCst);
                let _ = stream.set_nodelay(true);
                let (handler, requests) = (handler.clone(), requests.clone());
                thread::spawn(move || {
                    while let Some(request) = Request::read(&stream) {
                        requests.lock().unwrap().push(request.clone());
                        let response = handler(&request);
                        let sent = response.write(&stream, keep_alive);
                        if let Some(talk) = response.talk {
                            let role = Role::Server;
                            talk(Socket(WebSocket::from_raw_socket(stream, role, None)));
                            break;
                        }
                        if !keep_alive || sent.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Mock {
            url,
            log,
            connections,
        }
    }

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    pub fn log(&self) -> Vec<Request> {
        self.log.lock().unwrap().clone()
    }

    pub fn last(&self) -> Request {
        self.log().pop().expect("no request was received")
    }
}
