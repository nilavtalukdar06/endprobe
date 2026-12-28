use serde_json::Value;

use super::registry::Registry;
use super::{adds, destroys, read_only};
use crate::bail;
use crate::db::{read, write};
use crate::models::Id;
use crate::schemas::{Strings, strings_schema};
use crate::services::mocks::{self, MockSettings, NewResponse};
use crate::services::received::{self, Owner};

arguments! {
    struct CreateMock {
        #[schemars(description = "ID of a registered API whose OpenAPI document was discovered")]
        api_id: Id,
        #[schemars(description = "Part of the mock's URL; default comes from the API's name")]
        name: Option<String>,
        #[schemars(description = "Remember records that are created, changed and deleted")]
        #[serde(default = "yes")]
        stateful: bool,
        #[schemars(description = "Refuse requests that do not match the API's document")]
        #[serde(default = "yes")]
        validate_requests: bool,
        #[schemars(description = "Answer 401 without credentials where the document asks for them; any value is accepted")]
        #[serde(default = "yes")]
        require_auth: bool,
    }

    struct ListMocks {
        #[schemars(description = "Only this API's mocks")]
        api_id: Option<Id>,
    }

    struct SetResponse {
        #[schemars(description = "Mock server ID from list_mock_servers")]
        mock_id: Id,
        method: String,
        #[schemars(description = "Documented path such as /users/{id}, or one address such as /users/7")]
        path: String,
        #[serde(default = "ok_status")]
        #[schemars(range(min = 200, max = 599))]
        status_code: u16,
        #[serde(default)]
        #[schemars(schema_with = "strings_schema")]
        headers: Strings,
        #[schemars(description = "Object or array sent as JSON, or text; without it, the documented body for the status")]
        body: Option<Value>,
        #[serde(default)]
        #[schemars(range(min = 0, max = 60000))]
        delay_ms: u32,
        #[schemars(description = "Answer only this many requests, then as before; default is no limit")]
        #[schemars(range(min = 1, max = 1000))]
        times: Option<i64>,
    }

    struct ResetMock {
        #[schemars(description = "Mock server ID from list_mock_servers")]
        mock_id: Id,
        #[schemars(description = "Keep what set_mock_response has set")]
        #[serde(default)]
        keep_responses: bool,
    }

    struct OneMock {
        #[schemars(description = "Mock server ID from list_mock_servers")]
        mock_id: Id,
    }

    struct ListReceived {
        #[schemars(description = "Give one of mock_id, webhook_id and emails")]
        mock_id: Option<Id>,
        webhook_id: Option<Id>,
        #[schemars(description = "List the emails that were received")]
        #[serde(default)]
        emails: bool,
        #[serde(default = "twenty")]
        #[schemars(range(min = 1, max = 200))]
        limit: i64,
    }

    struct OneReceived {
        #[schemars(description = "Request ID from list_received_requests, wait_for_webhook or wait_for_email")]
        request_id: Id,
    }
}

fn yes() -> bool {
    true
}

fn ok_status() -> u16 {
    200
}

fn twenty() -> i64 {
    20
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct DeletedByName {
    pub deleted: String,
}

pub fn register(tools: &mut Registry) {
    tools.tool(
        "create_mock_server",
        "Create a stand-in for an API from its OpenAPI document, at a URL on the user's computer, \
         or change the settings of one with the same name. A caller can also ask for a documented \
         status with the header x-mock-status.",
        adds(),
        |CreateMock {
             api_id,
             name,
             stateful,
             validate_requests,
             require_auth,
         }| {
            let settings = MockSettings {
                stateful,
                validate_requests,
                require_auth,
            };
            write(|db| mocks::create(db, api_id, name, &settings))
        },
    );
    tools.list_tool(
        "list_mock_servers",
        "List the mock servers with their URLs, settings and set responses.",
        read_only(),
        |ListMocks { api_id }| read(|db| mocks::list(db, api_id)),
    );
    tools.tool(
        "set_mock_response",
        "Choose what a mock server answers for one endpoint, such as an error, special data or a \
         slow response. Replaces an earlier choice for the same method and path.",
        adds(),
        |SetResponse {
             mock_id,
             method,
             path,
             status_code,
             headers,
             body,
             delay_ms,
             times,
         }| {
            let response = NewResponse {
                method,
                path,
                status_code,
                headers,
                body,
                delay_ms,
                times,
            };
            write(|db| mocks::set_response(db, mock_id, response))
        },
    );
    tools.tool(
        "reset_mock_server",
        "Return a mock server to its first state: forget its records, received requests and set \
         responses.",
        destroys(),
        |ResetMock {
             mock_id,
             keep_responses,
         }| write(|db| mocks::reset(db, mock_id, keep_responses)),
    );
    tools.tool(
        "delete_mock_server",
        "Permanently delete a mock server and the requests it received.",
        destroys(),
        |OneMock { mock_id }| {
            let deleted = write(|db| mocks::delete(db, mock_id))?;
            Ok(DeletedByName { deleted })
        },
    );
    tools.list_tool(
        "list_received_requests",
        "List the requests that a mock server or a webhook received, or the received emails, \
         newest first. The newest 200 of each are kept.",
        read_only(),
        |ListReceived {
             mock_id,
             webhook_id,
             emails,
             limit,
         }| {
            read(|db| {
                let owner = match (mock_id, webhook_id, emails) {
                    (Some(id), None, false) => Owner::Mock(mocks::get(db, id)?.id),
                    (None, Some(id), false) => {
                        Owner::Webhook(crate::services::webhooks::get(db, id)?.id)
                    }
                    (None, None, true) => Owner::Emails,
                    _ => bail!("Give one of mock_id, webhook_id and emails"),
                };
                received::list(db, owner, limit)
            })
        },
    );
    tools.tool(
        "get_received_request",
        "Get the headers, query and body of a request that a mock server or a webhook received, or \
         an email with its text, HTML and links.",
        read_only(),
        |OneReceived { request_id }| read(|db| received::describe(&received::get(db, request_id)?)),
    );
}
