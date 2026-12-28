use serde_json::Value;

use super::mocks::DeletedByName;
use super::registry::{NoArguments, Registry};
use super::{adds, destroys, read_only, sends};
use crate::db::{read, write};
use crate::models::Id;
use crate::schemas::{AssertionSpec, EmailResult};
use crate::services::listener;
use crate::services::received::Owner;
use crate::services::webhooks::{self, Waiting};

arguments! {
    struct CreateWebhook {
        #[schemars(description = "Part of the webhook's URL, such as payments")]
        name: String,
        #[schemars(description = "Status to answer the sender with")]
        #[serde(default = "ok_status")]
        #[schemars(range(min = 200, max = 599))]
        status_code: u16,
        #[schemars(description = "Object or array sent as JSON, or text; default is no body")]
        #[serde(default)]
        response_body: Value,
    }

    struct OneWebhook {
        #[schemars(description = "Webhook ID from list_webhooks")]
        webhook_id: Id,
    }

    struct WaitForWebhook {
        #[schemars(description = "Webhook ID from list_webhooks")]
        webhook_id: Id,
        #[schemars(description = "What the request must match. field is method, path, query.<name>, headers.<name> or body.<path>")]
        #[serde(default)]
        assertions: Vec<AssertionSpec>,
        #[schemars(description = "Also accept requests that arrived this long before the call")]
        #[serde(default = "sixty")]
        #[schemars(range(min = 0, max = 86400))]
        since_seconds: f64,
        #[serde(default = "thirty")]
        #[schemars(range(min = 0, max = 300))]
        wait_seconds: f64,
    }

    struct WaitForEmail {
        #[schemars(description = "Address the email must be sent to; default is any")]
        to: Option<String>,
        #[schemars(description = "What the email must match. field is body.subject, body.text, body.html, body.links[n], body.from or headers.<name>")]
        #[serde(default)]
        assertions: Vec<AssertionSpec>,
        #[schemars(description = "Also accept emails that arrived this long before the call")]
        #[serde(default = "sixty")]
        #[schemars(range(min = 0, max = 86400))]
        since_seconds: f64,
        #[serde(default = "thirty")]
        #[schemars(range(min = 0, max = 300))]
        wait_seconds: f64,
    }

    struct Replay {
        #[schemars(description = "Request ID from list_received_requests or wait_for_webhook")]
        request_id: Id,
        #[schemars(description = "Full URL of the handler to send it to")]
        url: String,
    }
}

fn ok_status() -> u16 {
    200
}

fn sixty() -> f64 {
    60.0
}

fn thirty() -> f64 {
    30.0
}

pub fn register(tools: &mut Registry) {
    tools.tool(
        "create_webhook",
        "Create a URL on the user's computer that records every request sent to it, or change the \
         answer of one with the same name. Services on the internet need a tunnel to reach it.",
        adds(),
        |CreateWebhook {
             name,
             status_code,
             response_body,
         }| write(|db| webhooks::create(db, &name, status_code, &response_body)),
    );
    tools.list_tool(
        "list_webhooks",
        "List the webhooks with their URLs and how many requests each holds.",
        read_only(),
        |NoArguments {}| read(webhooks::list),
    );
    tools.tool(
        "wait_for_webhook",
        "Wait until a webhook receives a request that matches every assertion, and return it. \
         Trigger the event first.",
        read_only(),
        |WaitForWebhook {
             webhook_id,
             assertions,
             since_seconds,
             wait_seconds,
         }| {
            let waiting = Waiting {
                to: None,
                wanted: &assertions,
                since_seconds,
                wait_seconds,
            };
            webhooks::wait(Owner::Webhook(webhook_id), &waiting)
        },
    );
    tools.tool(
        "wait_for_email",
        "Wait until the API under test sends an email, and return it. Endprobe receives emails by \
         SMTP while its serve command runs: set the API's SMTP server to the address in smtp, \
         without encryption and with any login. Nothing is delivered. Inside a test, use a step \
         with receive.",
        read_only(),
        |WaitForEmail {
             to,
             assertions,
             since_seconds,
             wait_seconds,
         }| {
            let waiting = Waiting {
                to: to.as_deref(),
                wanted: &assertions,
                since_seconds,
                wait_seconds,
            };
            let found = webhooks::wait(Owner::Emails, &waiting)?;
            let smtp = read(listener::smtp_address)?;
            Ok(EmailResult { found, smtp })
        },
    );
    tools.tool(
        "replay_webhook",
        "Send a received webhook request again, with its original method, headers and body, to a \
         handler under development.",
        sends(),
        |Replay { request_id, url }| webhooks::replay(request_id, &url),
    );
    tools.tool(
        "delete_webhook",
        "Permanently delete a webhook and the requests it received.",
        destroys(),
        |OneWebhook { webhook_id }| {
            let deleted = write(|db| webhooks::delete(db, webhook_id))?;
            Ok(DeletedByName { deleted })
        },
    );
}
