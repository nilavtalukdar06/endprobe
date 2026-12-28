use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use uuid::Uuid;

use crate::mock::{Mock, Request, Response};

pub const BUGS: [&str; 15] = [
    "reads_others_records",
    "deletes_others_records",
    "sign_up_takes_a_role",
    "token_survives_sign_out",
    "duplicate_race",
    "duplicate_accepted",
    "update_not_saved",
    "delete_not_done",
    "leaks_password_hash",
    "crashes_on_a_quote",
    "maximum_not_enforced",
    "wrong_response_type",
    "list_needs_no_login",
    "accepts_unsigned_tokens",
    "crashes_on_second_delete",
];
pub const OWNER: (&str, &str) = ("owner@planted.test", "Owner-pass-1");
pub const OTHER: (&str, &str) = ("other@planted.test", "Other-pass-1");
pub const OWNER_TOKEN: &str = "owner-token-123456";
pub const OTHER_TOKEN: &str = "other-token-123456";

struct User {
    email: String,
    password: String,
    name: String,
    role: String,
}

struct Project {
    owner: usize,
    fields: Value,
}

#[derive(Default)]
struct State {
    users: Vec<User>,
    tokens: HashMap<String, usize>,
    projects: BTreeMap<u64, Project>,
    last_id: u64,
}

impl State {
    fn add_project(&mut self, owner: usize, fields: Value) -> u64 {
        self.last_id += 1;
        self.projects
            .insert(self.last_id, Project { owner, fields });
        self.last_id
    }

    fn has_slug(&self, slug: &Value) -> bool {
        self.projects.values().any(|p| p.fields["slug"] == *slug)
    }
}

pub fn spec() -> Value {
    let schema = |name: &str| json!({"$ref": format!("#/components/schemas/{name}")});
    let body = |name: &str| json!({"required": true, "content": {"application/json": {"schema": schema(name)}}});
    let answer = |schema: Value| json!({"description": "ok", "content": {"application/json": {"schema": schema}}});
    let responses = |status: &str, answer: Value, others: &[&str]| {
        let mut all = json!({ status: answer });
        for other in others {
            all[*other] = json!({"description": "refused"});
        }
        all
    };
    let id = json!([{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}]);
    let session = json!({"type": "object", "required": ["session"], "properties": {
        "session": {"type": "object", "required": ["token"], "properties": {"token": {"type": "string"}}}}});
    json!({
        "openapi": "3.0.3",
        "info": {"title": "Planted", "version": "1"},
        "security": [{"bearer": []}],
        "components": {
            "securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}},
            "schemas": {
                "SignUp": {"type": "object", "required": ["email", "password", "name"], "properties": {
                    "email": {"type": "string", "format": "email", "example": "jane@example.com"},
                    "password": {"type": "string", "minLength": 8, "maxLength": 72},
                    "name": {"type": "string", "minLength": 1, "maxLength": 80}}},
                "Login": {"type": "object", "required": ["email", "password"], "properties": {
                    "email": {"type": "string", "format": "email"}, "password": {"type": "string"}}},
                "User": {"type": "object", "required": ["id", "email", "name", "role"], "properties": {
                    "id": {"type": "integer"}, "email": {"type": "string"},
                    "name": {"type": "string"}, "role": {"type": "string"}}},
                "NewProject": {"type": "object", "required": ["name", "slug", "budget"], "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 100},
                    "slug": {"type": "string", "minLength": 3, "maxLength": 60, "example": "my-project"},
                    "budget": {"type": "integer", "minimum": 0, "maximum": 1000},
                    "notes": {"type": "string", "maxLength": 5000}}},
                "ProjectChanges": {"type": "object", "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 100},
                    "budget": {"type": "integer", "minimum": 0, "maximum": 1000}}},
                "Project": {"type": "object", "required": ["id", "name", "slug", "budget"], "properties": {
                    "id": {"type": "integer"}, "name": {"type": "string"}, "slug": {"type": "string"},
                    "budget": {"type": "integer"}, "notes": {"type": "string"}}}
            }
        },
        "paths": {
            "/auth/signup": {"post": {"summary": "Sign up", "security": [], "requestBody": body("SignUp"),
                "responses": responses("201", answer(schema("User")), &["400", "409", "422"])}},
            "/auth/login": {"post": {"summary": "Log in", "security": [], "requestBody": body("Login"),
                "responses": responses("200", answer(session), &["400", "401", "422"])}},
            "/auth/logout": {"post": {"summary": "Log out",
                "responses": responses("204", json!({"description": "done"}), &["401"])}},
            "/me": {"get": {"summary": "The signed-in user",
                "responses": responses("200", answer(schema("User")), &["401"])}},
            "/projects": {
                "get": {"summary": "List projects", "responses": responses(
                    "200", answer(json!({"type": "array", "items": schema("Project")})), &["401"])},
                "post": {"summary": "Create a project", "requestBody": body("NewProject"),
                    "responses": responses("201", answer(schema("Project")), &["400", "401", "409", "422"])}
            },
            "/projects/{id}": {
                "parameters": id,
                "get": {"summary": "Get a project",
                    "responses": responses("200", answer(schema("Project")), &["401", "404"])},
                "patch": {"summary": "Update a project", "requestBody": body("ProjectChanges"),
                    "responses": responses("200", answer(schema("Project")), &["400", "401", "404", "422"])},
                "delete": {"summary": "Delete a project",
                    "responses": responses("204", json!({"description": "done"}), &["401", "404"])}
            }
        }
    })
}

fn refusal(status: u16) -> Response {
    Response::json(status, json!({"error": "refused"}))
}

fn is_valid(name: &str, body: &Value) -> bool {
    let schema = &spec()["components"]["schemas"][name];
    let email = body["email"].as_str();
    let has_email = email.is_none_or(|email| {
        let parts = email.split_once('@');
        parts.is_some_and(|(user, host)| !user.is_empty() && host.contains('.'))
    });
    has_email && jsonschema::is_valid(schema, body)
}

fn show(id: u64, project: &Project, text_budget: bool) -> Value {
    let mut shown = json!({"id": id});
    for (name, value) in project.fields.as_object().unwrap() {
        shown[name] = value.clone();
    }
    if text_budget {
        shown["budget"] = shown["budget"].to_string().into();
    }
    shown
}

struct Api {
    bug: Option<&'static str>,
    state: Mutex<State>,
}

impl Api {
    fn has(&self, bug: &str) -> bool {
        assert!(BUGS.contains(&bug));
        self.bug == Some(bug)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn user(&self, request: &Request) -> Option<usize> {
        let token = request.header("authorization")?.strip_prefix("Bearer ")?;
        if self.has("accepts_unsigned_tokens") && token.starts_with("eyJ") && token.ends_with('.') {
            return Some(0);
        }
        self.state().tokens.get(token).copied()
    }

    fn body(request: &Request, schema: &str) -> Result<Value, Response> {
        let body: Value = serde_json::from_str(&request.body).map_err(|_| refusal(400))?;
        if !is_valid(schema, &body) {
            return Err(refusal(422));
        }
        Ok(body)
    }

    fn sign_up(&self, request: &Request) -> Result<Response, Response> {
        let body = Api::body(request, "SignUp")?;
        let text = |name: &str| body[name].as_str().unwrap().to_string();
        let mut state = self.state();
        if state.users.iter().any(|user| user.email == text("email")) {
            return Err(refusal(409));
        }
        let role = body["role"].as_str();
        let role = role.filter(|_| self.has("sign_up_takes_a_role"));
        state.users.push(User {
            email: text("email"),
            password: text("password"),
            name: text("name"),
            role: role.unwrap_or("member").to_string(),
        });
        let id = state.users.len();
        let shown =
            json!({"id": id, "email": body["email"], "name": body["name"], "role": "member"});
        Ok(Response::json(201, shown))
    }

    fn login(&self, request: &Request) -> Result<Response, Response> {
        let body = Api::body(request, "Login")?;
        let mut state = self.state();
        let found = state.users.iter().position(|user| {
            body["email"] == user.email.as_str() && body["password"] == user.password.as_str()
        });
        let user = found.ok_or_else(|| refusal(401))?;
        let token = Uuid::new_v4().to_string();
        state.tokens.insert(token.clone(), user);
        Ok(Response::json(200, json!({"session": {"token": token}})))
    }

    fn create(&self, request: &Request, user: usize) -> Result<Response, Response> {
        let schema = "NewProject";
        let mut body: Value = serde_json::from_str(&request.body).map_err(|_| refusal(400))?;
        let budget = body["budget"].clone();
        if self.has("maximum_not_enforced") && budget.as_i64() > Some(1000) {
            body["budget"] = json!(1000);
        }
        if !is_valid(schema, &body) {
            return Err(refusal(422));
        }
        body["budget"] = budget;
        if self.has("crashes_on_a_quote") && body["name"].as_str().unwrap().contains('\'') {
            return Err(refusal(500));
        }
        let known = ["name", "slug", "budget", "notes"];
        body.as_object_mut()
            .unwrap()
            .retain(|name, _| known.contains(&name.as_str()));
        if !self.has("duplicate_accepted") && self.state().has_slug(&body["slug"]) {
            return Err(refusal(409));
        }
        if self.has("duplicate_race") {
            thread::sleep(Duration::from_millis(30));
        }
        let mut state = self.state();
        let careful = !self.has("duplicate_race") && !self.has("duplicate_accepted");
        if careful && state.has_slug(&body["slug"]) {
            return Err(refusal(409));
        }
        let id = state.add_project(user, body);
        let shown = show(id, &state.projects[&id], self.has("wrong_response_type"));
        Ok(Response::json(201, shown))
    }

    fn project(&self, request: &Request, user: usize, id: &str) -> Result<Response, Response> {
        let id: u64 = id.parse().map_err(|_| refusal(404))?;
        let changes = match &*request.method {
            "PATCH" => Some(Api::body(request, "ProjectChanges")?),
            _ => None,
        };
        let mut state = self.state();
        let any_owner = match &*request.method {
            "GET" => self.has("reads_others_records"),
            "DELETE" => self.has("deletes_others_records"),
            _ => false,
        };
        let is_visible = |project: &Project| any_owner || project.owner == user;
        if !state.projects.get(&id).is_some_and(is_visible) {
            let crash = request.method == "DELETE" && self.has("crashes_on_second_delete");
            return Err(refusal(if crash { 500 } else { 404 }));
        }
        let text_budget = self.has("wrong_response_type");
        if request.method == "DELETE" {
            if !self.has("delete_not_done") {
                state.projects.remove(&id);
            }
            return Ok(Response::empty(204));
        }
        let project = state.projects.get_mut(&id).unwrap();
        let before = project.fields.clone();
        for (name, value) in changes.iter().filter_map(Value::as_object).flatten() {
            if ["name", "budget"].contains(&name.as_str()) {
                project.fields[name] = value.clone();
            }
        }
        let shown = show(id, project, text_budget);
        if self.has("update_not_saved") {
            project.fields = before;
        }
        Ok(Response::json(200, shown))
    }

    fn answer(&self, request: &Request) -> Result<Response, Response> {
        let (method, path) = (&*request.method, &*request.path);
        match (method, path) {
            ("GET", "/openapi.json") => return Ok(Response::json(200, spec())),
            ("POST", "/auth/signup") => return self.sign_up(request),
            ("POST", "/auth/login") => return self.login(request),
            _ => {}
        }
        let open = path == "/projects" && method == "GET" && self.has("list_needs_no_login");
        let user = self.user(request).or(open.then_some(0));
        let user = user.ok_or_else(|| refusal(401))?;
        let text_budget = self.has("wrong_response_type");
        match (method, path) {
            ("POST", "/auth/logout") => {
                if !self.has("token_survives_sign_out") {
                    let token = request
                        .header("authorization")
                        .unwrap()
                        .replace("Bearer ", "");
                    self.state().tokens.remove(&token);
                }
                Ok(Response::empty(204))
            }
            ("GET", "/me") => {
                let state = self.state();
                let found = &state.users[user];
                let mut shown = json!({"id": user + 1, "email": found.email, "name": found.name,
                                       "role": found.role});
                if self.has("leaks_password_hash") {
                    shown["passwordHash"] = "$2b$10$abcdefghijklmnopqrstuv".into();
                }
                Ok(Response::json(200, shown))
            }
            ("GET", "/projects") => {
                let state = self.state();
                let own = state.projects.iter().filter(|(_, p)| p.owner == user);
                let own = own.map(|(id, project)| show(*id, project, text_budget));
                Ok(Response::json(200, own.collect()))
            }
            ("POST", "/projects") => self.create(request, user),
            _ => match path.strip_prefix("/projects/") {
                Some(id) => self.project(request, user, id),
                None => Err(refusal(404)),
            },
        }
    }
}

pub fn planted(bug: Option<&'static str>) -> Mock {
    let mut state = State::default();
    for ((email, password), token) in [(OWNER, OWNER_TOKEN), (OTHER, OTHER_TOKEN)] {
        state.tokens.insert(token.to_string(), state.users.len());
        state.users.push(User {
            email: email.into(),
            password: password.into(),
            name: "Seeded".into(),
            role: "member".into(),
        });
    }
    state.add_project(0, json!({"name": "Mine", "slug": "seed-mine", "budget": 5}));
    state.add_project(
        1,
        json!({"name": "Theirs", "slug": "seed-theirs", "budget": 5}),
    );
    let state = Mutex::new(state);
    let api = Api { bug, state };
    Mock::start(move |request| api.answer(request).unwrap_or_else(|refused| refused))
}
