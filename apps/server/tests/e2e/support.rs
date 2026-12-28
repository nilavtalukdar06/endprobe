use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use jsonschema::Validator;
use rusqlite::Connection;
use rusqlite::types::Value as SqlValue;
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub const NOWHERE: &str = "http://127.0.0.1:1";

pub struct DataDir(PathBuf);

impl DataDir {
    pub fn new() -> DataDir {
        let path = std::env::temp_dir().join(format!("endprobe-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        DataDir(path.canonicalize().unwrap())
    }

    pub fn database(&self) -> Connection {
        Connection::open(self.join("app.db")).unwrap()
    }
}

impl Deref for DataDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("The server's data and log are in {}", self.display());
        } else {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

pub fn test_data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

pub fn server(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_endprobe"));
    command
        .env_clear()
        .env("ENDPROBE_DATA_DIR", root)
        .current_dir(root)
        .stdin(Stdio::null());
    command
}

pub fn tool_definitions() -> &'static Value {
    static TOOLS: OnceLock<Value> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let shown = server(&std::env::temp_dir()).arg("tools").output().unwrap();
        serde_json::from_slice(&shown.stdout).unwrap()
    })
}

pub struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    messages: Receiver<Value>,
    last_id: Cell<u64>,
    log: PathBuf,
    outputs: HashMap<String, Validator>,
}

impl Client {
    pub fn start(root: &Path) -> Client {
        Client::with_settings(root, &[])
    }

    pub fn with_settings(root: &Path, settings: &[(&str, &str)]) -> Client {
        let log = root.join(format!("server-{}.log", Uuid::new_v4()));
        let mut child = server(root)
            .envs(settings.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, messages) = channel();
        thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let message = serde_json::from_str(&line).expect("stdout must hold only MCP");
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        let mut client = Client {
            stdin: child.stdin.take(),
            child,
            messages,
            last_id: Cell::new(0),
            log,
            outputs: HashMap::new(),
        };
        client.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "tests", "version": "1"}}),
        );
        client.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        client.outputs = list(tool_definitions())
            .iter()
            .map(|tool| {
                let validator = jsonschema::validator_for(&tool["outputSchema"]).unwrap();
                (text(&tool["name"]).to_string(), validator)
            })
            .collect();
        client
    }

    fn send(&self, message: Value) {
        let mut stdin = self.stdin.as_ref().unwrap();
        stdin.write_all(format!("{message}\n").as_bytes()).unwrap();
    }

    #[track_caller]
    pub fn request(&self, method: &str, params: Value) -> Value {
        match self.try_request(method, params) {
            Ok(result) => result,
            Err(error) => panic!("{method}: {error}"),
        }
    }

    #[track_caller]
    pub fn try_request(&self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.last_id.get() + 1;
        self.last_id.set(id);
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut message = self
                .messages
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|error| panic!("no answer to {method}: {error}"));
            if message["id"] == id {
                if !message["error"].is_null() {
                    return Err(message["error"].take());
                }
                return Ok(message["result"].take());
            }
        }
    }

    #[track_caller]
    fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        let mut result = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        if result["isError"] == true {
            return Err(result["content"][0]["text"].as_str().unwrap().to_string());
        }
        let mut data = result["structuredContent"].take();
        let breaks: Vec<_> = self.outputs[tool]
            .iter_errors(&data)
            .map(|error| format!("{}: {error}", error.instance_path()))
            .collect();
        assert!(
            breaks.is_empty(),
            "{tool} broke its output schema: {breaks:?}"
        );
        match data.as_object_mut() {
            Some(fields) if fields.len() == 1 && fields.contains_key("result") => {
                Ok(fields["result"].take())
            }
            _ => Ok(data),
        }
    }

    #[track_caller]
    pub fn ok(&self, tool: &str, arguments: Value) -> Value {
        match self.call(tool, arguments) {
            Ok(result) => result,
            Err(error) => panic!("{tool} failed: {error}"),
        }
    }

    #[track_caller]
    pub fn fails(&self, tool: &str, arguments: Value, text: &str) {
        match self.call(tool, arguments.clone()) {
            Ok(result) => panic!("{tool} accepted {arguments}: {result}"),
            Err(error) => assert!(error.contains(text), "{tool} {arguments}: {error}"),
        }
    }

    #[track_caller]
    pub fn drafts(&self, tool: &str, arguments: Value) -> Value {
        let made = self.ok(tool, arguments);
        let mut full = json!({"test_cases": [], "notes": made["notes"]});
        while made["total"].as_u64() > Some(0) {
            let offset = list(&full["test_cases"]).len();
            let page = json!({"ids": [made["batch_id"]], "offset": offset, "limit": 100});
            let page = self.ok("get_generated_tests", page);
            let cases = full["test_cases"].as_array_mut().unwrap();
            cases.extend(list(&page["test_cases"]).iter().cloned());
            if page["next_offset"].is_null() {
                break;
            }
        }
        full
    }

    #[track_caller]
    pub fn register(&self, name: &str, base_url: &str) -> Value {
        self.ok("register_api", json!({"name": name, "base_url": base_url}))["id"].take()
    }

    #[track_caller]
    pub fn endpoints(&self, api: &Value) -> HashMap<String, Value> {
        let listed = self.ok("list_endpoints", json!({"api_id": api}));
        let name = |e: &Value| format!("{} {}", text(&e["method"]), text(&e["path"]));
        list(&listed["endpoints"])
            .iter()
            .map(|e| (name(e), e["endpoint_id"].clone()))
            .collect()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let start = Instant::now();
        while matches!(self.child.try_wait(), Ok(None)) {
            if start.elapsed() > Duration::from_secs(10) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                assert!(thread::panicking(), "the server did not exit");
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        if !thread::panicking() {
            let log = fs::read_to_string(&self.log).unwrap();
            for sign in ["panicked", "broke off"] {
                assert!(!log.contains(sign), "{log}");
            }
        }
    }
}

#[track_caller]
pub fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("not text: {value}"))
}

#[track_caller]
pub fn list(value: &Value) -> &Vec<Value> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("not a list: {value}"))
}

#[track_caller]
pub fn each(items: &Value, field: &str) -> Vec<Value> {
    list(items).iter().map(|item| item[field].clone()).collect()
}

#[track_caller]
pub fn named<'a>(items: &'a Value, name: &str) -> &'a Value {
    list(items)
        .iter()
        .find(|item| item["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {items}"))
}

pub fn with(mut base: Value, fields: Value) -> Value {
    for (name, value) in fields.as_object().unwrap() {
        base[name] = value.clone();
    }
    base
}

pub fn random_id() -> Value {
    json!(Uuid::new_v4())
}

pub fn check(field: &str, operator: &str, expected: impl Serialize) -> Value {
    json!({"field": field, "operator": operator, "expected": expected})
}

pub fn status(expected: u16) -> Value {
    check("status", "equals", expected)
}

pub fn step(method: &str, url: &str, assertions: &[Value]) -> Value {
    json!({"name": format!("{method} {url}"), "request": {"method": method, "url": url},
           "assertions": assertions})
}

pub fn get(url: &str, assertions: &[Value]) -> Value {
    step("GET", url, assertions)
}

pub fn case(api: &Value, name: &str, steps: &[Value]) -> Value {
    json!({"api_id": api, "name": name, "test_type": "happy_path", "steps": steps})
}

pub fn rows(db: &Connection, sql: &str) -> Vec<Vec<SqlValue>> {
    let mut query = db.prepare(sql).unwrap();
    let width = query.column_count();
    query
        .query_map([], |row| (0..width).map(|i| row.get(i)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

pub fn count(db: &Connection, table: &str) -> i64 {
    let sql = format!("SELECT count(*) FROM {table}");
    db.query_row(&sql, [], |row| row.get(0)).unwrap()
}

pub fn tables(db: &Connection) -> Vec<String> {
    let sql = "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name";
    let mut query = db.prepare(sql).unwrap();
    let names = query.query_map([], |row| row.get(0)).unwrap();
    names.collect::<Result<_, _>>().unwrap()
}

#[track_caller]
pub fn assert_not_stored(db: &Connection, secrets: &[&str]) {
    for table in tables(db) {
        for row in rows(db, &format!("SELECT * FROM {table}")) {
            for cell in row {
                let found = match &cell {
                    SqlValue::Text(text) => text.clone(),
                    SqlValue::Blob(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                    _ => continue,
                };
                for secret in secrets {
                    assert!(!found.contains(secret), "{secret} is in {table}: {found}");
                }
            }
        }
    }
}
