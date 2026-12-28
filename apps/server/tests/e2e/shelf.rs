use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::mock::{Mock, Request, Response};

pub const BUGS: [&str; 12] = [
    "replaces_others_shelves",
    "shows_books_on_others_shelves",
    "lists_everything",
    "sign_up_takes_a_role",
    "account_takes_a_role",
    "session_survives_sign_out",
    "user_name_race",
    "title_is_cut",
    "deleted_shelf_readable",
    "search_crashes_on_a_percent_sign",
    "negative_limit_crashes",
    "takes_unknown_visibility",
];
pub const SESSION: &str = "seeded-session-1";

#[derive(Default)]
struct State {
    users: Vec<Value>,
    sessions: HashMap<String, usize>,
    shelves: IndexMap<String, (usize, Value)>,
    books: BTreeMap<String, (String, Value)>,
    deleted: Vec<String>,
}

pub fn spec() -> Value {
    let body = |name: &str| {
        json!({"required": true, "content": {"application/json": {
        "schema": {"$ref": format!("#/components/schemas/{name}")}}}})
    };
    let data = |schema: Value| {
        json!({"description": "ok", "content": {"application/json": {"schema": {
        "type": "object", "required": ["data"], "properties": {"data": schema}}}}})
    };
    let one = |name: &str| data(json!({"$ref": format!("#/components/schemas/{name}")}));
    let many = |name: &str| {
        data(json!({"type": "array", "items": {"$ref": format!("#/components/schemas/{name}")}}))
    };
    let responses = |status: &str, answer: Value, others: &[&str]| {
        let mut all = json!({ status: answer });
        for other in others {
            all[*other] = json!({"description": "refused"});
        }
        all
    };
    let in_path = |names: &[&str]| -> Value {
        let parameter = |name: &&str| {
            json!({"name": name, "in": "path", "required": true,
            "schema": {"type": "string", "format": "uuid"}})
        };
        names.iter().map(parameter).collect()
    };
    let done = || json!({"description": "done"});
    json!({
        "openapi": "3.1.0",
        "info": {"title": "Shelf", "version": "1"},
        "servers": [{"url": "/api/v1"}],
        "security": [{"session": []}],
        "components": {
            "securitySchemes": {"session": {"type": "apiKey", "in": "cookie", "name": "sid"}},
            "schemas": {
                "Registration": {"type": "object", "required": ["username", "password"], "properties": {
                    "username": {"type": "string", "pattern": "^[a-z0-9_]{3,24}$"},
                    "password": {"type": "string", "minLength": 10},
                    "displayName": {"type": "string", "maxLength": 40}}},
                "Credentials": {"type": "object", "required": ["username", "password"], "properties": {
                    "username": {"type": "string"}, "password": {"type": "string"}}},
                "Account": {"type": "object", "required": ["id", "username", "role"], "properties": {
                    "id": {"type": "string", "format": "uuid"}, "username": {"type": "string"},
                    "displayName": {"type": ["string", "null"]}, "role": {"type": "string"}}},
                "AccountChange": {"type": "object", "required": ["displayName"], "properties": {
                    "displayName": {"type": "string", "maxLength": 40}}},
                "ShelfInput": {"type": "object", "required": ["title", "visibility"], "properties": {
                    "title": {"type": "string", "minLength": 1, "maxLength": 50},
                    "visibility": {"type": "string", "enum": ["private", "public"]},
                    "position": {"type": "integer", "minimum": 1, "maximum": 99}}},
                "Shelf": {"type": "object", "required": ["id", "title", "visibility"], "properties": {
                    "id": {"type": "string", "format": "uuid"}, "title": {"type": "string"},
                    "visibility": {"type": "string"}, "position": {"type": "integer"},
                    "createdAt": {"type": "string", "format": "date-time"}}},
                "BookInput": {"type": "object", "required": ["isbn", "title"], "properties": {
                    "isbn": {"type": "string", "pattern": "^[0-9]{13}$"},
                    "title": {"type": "string", "minLength": 1},
                    "pages": {"type": "integer", "minimum": 1}}},
                "Book": {"type": "object", "required": ["id", "isbn", "title"], "properties": {
                    "id": {"type": "string", "format": "uuid"}, "isbn": {"type": "string"},
                    "title": {"type": "string"}, "pages": {"type": "integer"}}}
            }
        },
        "paths": {
            "/auth/register": {"post": {"security": [], "requestBody": body("Registration"),
                "responses": responses("201", one("Account"), &["400", "409", "422"])}},
            "/auth/login": {"post": {"security": [], "requestBody": body("Credentials"),
                "responses": responses("200", one("Account"), &["400", "401", "422"])}},
            "/auth/signout": {"post": {"responses": responses("204", done(), &["401"])}},
            "/account": {
                "get": {"responses": responses("200", one("Account"), &["401"])},
                "put": {"requestBody": body("AccountChange"),
                    "responses": responses("200", one("Account"), &["400", "401", "422"])}},
            "/shelves": {
                "get": {"parameters": [
                    {"name": "q", "in": "query", "schema": {"type": "string"}},
                    {"name": "limit", "in": "query", "schema":
                        {"type": "integer", "minimum": 1, "maximum": 100}}],
                    "responses": responses("200", many("Shelf"), &["400", "401"])},
                "post": {"requestBody": body("ShelfInput"),
                    "responses": responses("201", one("Shelf"), &["400", "401", "422"])}},
            "/shelves/{shelfId}": {
                "parameters": in_path(&["shelfId"]),
                "get": {"responses": responses("200", one("Shelf"), &["401", "404"])},
                "put": {"requestBody": body("ShelfInput"),
                    "responses": responses("200", one("Shelf"), &["400", "401", "404", "422"])},
                "delete": {"responses": responses("204", done(), &["401", "404"])}},
            "/shelves/{shelfId}/books": {
                "parameters": in_path(&["shelfId"]),
                "get": {"responses": responses("200", many("Book"), &["401", "404"])},
                "post": {"requestBody": body("BookInput"),
                    "responses": responses("201", one("Book"), &["400", "401", "404", "409", "422"])}},
            "/shelves/{shelfId}/books/{bookId}": {
                "parameters": in_path(&["shelfId", "bookId"]),
                "get": {"responses": responses("200", one("Book"), &["401", "404"])},
                "delete": {"responses": responses("204", done(), &["401", "404"])}}
        }
    })
}

fn refusal(status: u16) -> Response {
    Response::json(status, json!({"message": "refused"}))
}

fn with_id(id: &str, fields: &Value) -> Value {
    let mut shown = json!({"id": id});
    for (name, value) in fields.as_object().unwrap() {
        shown[name] = value.clone();
    }
    shown
}

struct Api {
    bug: Option<&'static str>,
    state: Mutex<State>,
}

type Answer = Result<Response, Response>;

impl Api {
    fn has(&self, bug: &str) -> bool {
        assert!(BUGS.contains(&bug));
        self.bug == Some(bug)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn body(&self, request: &Request, name: &str) -> Result<Value, Response> {
        let body: Value = serde_json::from_str(&request.body).map_err(|_| refusal(400))?;
        let mut schema = spec()["components"]["schemas"][name].clone();
        if self.has("takes_unknown_visibility") && name == "ShelfInput" {
            schema["properties"]["visibility"]
                .as_object_mut()
                .unwrap()
                .remove("enum");
        }
        if !jsonschema::is_valid(&schema, &body) {
            return Err(refusal(422));
        }
        let known = schema["properties"].as_object().unwrap();
        let takes_role = match name {
            "Registration" => self.has("sign_up_takes_a_role"),
            "AccountChange" => self.has("account_takes_a_role"),
            _ => false,
        };
        let mut body = body;
        body.as_object_mut()
            .unwrap()
            .retain(|name, _| known.contains_key(name) || takes_role && name == "role");
        Ok(body)
    }

    fn account(user: &Value) -> Value {
        json!({"data": {"id": user["id"], "username": user["username"],
                        "displayName": user["displayName"], "role": user["role"]}})
    }

    fn register(&self, request: &Request) -> Answer {
        let mut user = self.body(request, "Registration")?;
        let name = user["username"].clone();
        let is_taken = |state: &State| state.users.iter().any(|user| user["username"] == name);
        if is_taken(&self.state()) {
            return Err(refusal(409));
        }
        if self.has("user_name_race") {
            thread::sleep(Duration::from_millis(30));
        }
        let mut state = self.state();
        if !self.has("user_name_race") && is_taken(&state) {
            return Err(refusal(409));
        }
        user["id"] = Uuid::new_v4().to_string().into();
        if user.get("role").is_none() {
            user["role"] = "reader".into();
        }
        let shown = Api::account(&user);
        state.users.push(user);
        Ok(Response::json(201, shown))
    }

    fn login(&self, request: &Request) -> Answer {
        let given = self.body(request, "Credentials")?;
        let mut state = self.state();
        let same = |user: &Value| {
            user["username"] == given["username"] && user["password"] == given["password"]
        };
        let user = state.users.iter().position(same);
        let user = user.ok_or_else(|| refusal(401))?;
        let session = Uuid::new_v4().to_string();
        state.sessions.insert(session.clone(), user);
        let shown = Api::account(&state.users[user]);
        let cookie = format!("sid={session}; HttpOnly; Path=/");
        Ok(Response::json(200, shown).header("Set-Cookie", &cookie))
    }

    fn list(&self, request: &Request, user: usize) -> Answer {
        let query = |wanted: &str| {
            let mut pairs = request.query.iter();
            pairs
                .find(|(name, _)| name == wanted)
                .map(|(_, value)| value.clone())
        };
        let search = query("q").unwrap_or_default();
        if self.has("search_crashes_on_a_percent_sign") && search.contains('%') {
            return Err(refusal(500));
        }
        let limit = query("limit").unwrap_or("20".into()).parse::<i64>();
        if self.has("negative_limit_crashes") && limit.as_ref().is_ok_and(|limit| *limit < 0) {
            return Err(refusal(500));
        }
        let limit = limit.ok().filter(|limit| (1..=100).contains(limit));
        let limit = limit.ok_or_else(|| refusal(400))?;
        let state = self.state();
        let shown = state
            .shelves
            .iter()
            .rev()
            .filter(|(_, (owner, _))| *owner == user || self.has("lists_everything"))
            .filter(|(_, (_, shelf))| shelf["title"].as_str().unwrap().contains(&search))
            .take(limit as usize)
            .map(|(id, (_, shelf))| with_id(id, shelf));
        Ok(Response::json(
            200,
            json!({"data": shown.collect::<Vec<_>>()}),
        ))
    }

    fn save_shelf(&self, id: &str, user: usize, mut shelf: Value) -> Value {
        if self.has("title_is_cut") {
            let title: String = shelf["title"].as_str().unwrap().chars().take(8).collect();
            shelf["title"] = title.into();
        }
        shelf["createdAt"] = "2026-01-01T00:00:00Z".into();
        let shown = with_id(id, &shelf);
        self.state().shelves.insert(id.into(), (user, shelf));
        json!({"data": shown})
    }

    fn shelf(&self, request: &Request, user: usize, id: &str) -> Answer {
        let owner = self.state().shelves.get(id).map(|(owner, _)| *owner);
        let deleted = self.state().deleted.contains(&id.to_string());
        let readable = deleted && request.method == "GET" && self.has("deleted_shelf_readable");
        let any_owner = request.method == "PUT" && self.has("replaces_others_shelves");
        let owner = owner.filter(|owner| *owner == user || any_owner);
        let owner = owner.filter(|_| !deleted || readable);
        let owner = owner.ok_or_else(|| refusal(404))?;
        match &*request.method {
            "GET" => {
                let shown = with_id(id, &self.state().shelves[id].1);
                Ok(Response::json(200, json!({"data": shown})))
            }
            "PUT" => {
                let shelf = self.body(request, "ShelfInput")?;
                Ok(Response::json(200, self.save_shelf(id, owner, shelf)))
            }
            "DELETE" => {
                self.state().deleted.push(id.into());
                Ok(Response::empty(204))
            }
            _ => Err(refusal(405)),
        }
    }

    fn books(&self, request: &Request, user: usize, shelf: &str, book: Option<&str>) -> Answer {
        let any_owner = request.method == "GET" && self.has("shows_books_on_others_shelves");
        let mut state = self.state();
        let is_open = state
            .shelves
            .get(shelf)
            .is_some_and(|(owner, _)| *owner == user || any_owner)
            && !state.deleted.contains(&shelf.to_string());
        if !is_open {
            return Err(refusal(404));
        }
        let on_shelf = |(other, _): &(String, Value)| other == shelf;
        match (&*request.method, book) {
            ("GET", None) => {
                let books = state.books.iter().filter(|(_, book)| on_shelf(book));
                let shown: Vec<_> = books.map(|(id, (_, book))| with_id(id, book)).collect();
                Ok(Response::json(200, json!({ "data": shown })))
            }
            ("POST", None) => {
                let book = self.body(request, "BookInput")?;
                let mut books = state.books.values().filter(|book| on_shelf(book));
                if books.any(|(_, other)| other["isbn"] == book["isbn"]) {
                    return Err(refusal(409));
                }
                let id = Uuid::new_v4().to_string();
                let shown = with_id(&id, &book);
                state.books.insert(id, (shelf.into(), book));
                Ok(Response::json(201, json!({ "data": shown })))
            }
            (method, Some(id)) => {
                let found = state.books.get(id).filter(|book| on_shelf(book));
                let (_, book) = found.ok_or_else(|| refusal(404))?;
                let shown = with_id(id, book);
                if method == "DELETE" {
                    state.books.remove(id);
                    return Ok(Response::empty(204));
                }
                Ok(Response::json(200, json!({ "data": shown })))
            }
            _ => Err(refusal(405)),
        }
    }

    fn answer(&self, request: &Request) -> Answer {
        if request.path == "/openapi.json" {
            return Ok(Response::json(200, spec()));
        }
        let path = request.path.strip_prefix("/api/v1/");
        let path = path.ok_or_else(|| refusal(404))?;
        let parts: Vec<_> = path.split('/').collect();
        match (&*request.method, &*parts) {
            ("POST", ["auth", "register"]) => return self.register(request),
            ("POST", ["auth", "login"]) => return self.login(request),
            _ => {}
        }
        let cookies = request.header("cookie").unwrap_or_default().split("; ");
        let session = cookies
            .filter_map(|cookie| cookie.strip_prefix("sid="))
            .next();
        let session = session.unwrap_or_default();
        let user = self.state().sessions.get(session).copied();
        let user = user.ok_or_else(|| refusal(401))?;
        match (&*request.method, &*parts) {
            ("POST", ["auth", "signout"]) => {
                if !self.has("session_survives_sign_out") {
                    self.state().sessions.remove(session);
                }
                Ok(Response::empty(204))
            }
            ("GET", ["account"]) => {
                Ok(Response::json(200, Api::account(&self.state().users[user])))
            }
            ("PUT", ["account"]) => {
                let changes = self.body(request, "AccountChange")?;
                let mut state = self.state();
                for (name, value) in changes.as_object().unwrap() {
                    state.users[user][name] = value.clone();
                }
                Ok(Response::json(200, Api::account(&state.users[user])))
            }
            ("GET", ["shelves"]) => self.list(request, user),
            ("POST", ["shelves"]) => {
                let shelf = self.body(request, "ShelfInput")?;
                let id = Uuid::new_v4().to_string();
                Ok(Response::json(201, self.save_shelf(&id, user, shelf)))
            }
            (_, ["shelves", id]) => self.shelf(request, user, id),
            (_, ["shelves", id, "books"]) => self.books(request, user, id, None),
            (_, ["shelves", id, "books", book]) => self.books(request, user, id, Some(book)),
            _ => Err(refusal(404)),
        }
    }
}

pub fn shelf(bug: Option<&'static str>) -> Mock {
    let mut state = State::default();
    state.users.push(
        json!({"id": Uuid::new_v4().to_string(), "username": "seeded",
        "password": "seeded-pass-1", "displayName": null, "role": "reader"}),
    );
    state.sessions.insert(SESSION.into(), 0);
    let state = Mutex::new(state);
    let api = Api { bug, state };
    Mock::start(move |request| api.answer(request).unwrap_or_else(|refused| refused))
}
