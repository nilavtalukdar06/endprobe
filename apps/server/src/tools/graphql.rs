use std::time::Duration;

use rmcp::model::ToolAnnotations;
use serde_json::{Map, Value};

use super::registry::Registry;
use super::{read_only, sends};
use crate::db::read;
use crate::models::Id;
use crate::schemas::{SideRequest, Strings, optional_strings};
use crate::services::graphql::{self, Query, Subscription};

arguments! {
    struct DiscoverGraphql {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "Path of the GraphQL endpoint; default is /graphql")]
        path: Option<String>,
        #[schemars(description = "File with a saved introspection result, for when introspection is turned off")]
        introspection_path: Option<String>,
    }

    struct ListOperations {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "Needed only when the API has several GraphQL endpoints")]
        path: Option<String>,
        #[schemars(description = "Text to find in the kind, name or description")]
        search: Option<String>,
        #[serde(default = "fifty")]
        #[schemars(range(min = 1, max = 200))]
        limit: usize,
        #[serde(default)]
        #[schemars(range(min = 0))]
        offset: usize,
    }

    struct ExecuteGraphql {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "GraphQL query or mutation")]
        query: String,
        variables: Option<Map<String, Value>>,
        #[schemars(description = "Which operation to run, if the query holds several")]
        operation_name: Option<String>,
        #[schemars(description = "Path of the GraphQL endpoint; default is the discovered one")]
        path: Option<String>,
        #[serde(default)]
        #[schemars(schema_with = "optional_strings")]
        headers: Option<Strings>,
        #[schemars(description = "False sends without configured auth")]
        #[serde(default = "crate::schemas::yes")]
        use_auth: bool,
    }

    struct ExecuteSubscription {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "GraphQL subscription")]
        query: String,
        variables: Option<Map<String, Value>>,
        #[schemars(description = "Which operation to run, if the query holds several")]
        operation_name: Option<String>,
        #[schemars(description = "Payload of connection_init, where many servers expect the token, e.g. {\"Authorization\": \"Bearer {{auth_token}}\"}")]
        connection_params: Option<Map<String, Value>>,
        #[schemars(description = "HTTP request to send once subscribed, to cause the event")]
        #[serde(default)]
        trigger: Option<SideRequest>,
        #[schemars(description = "How many events to wait for")]
        #[schemars(range(min = 1, max = 100))]
        #[serde(default = "one")]
        events: usize,
        #[schemars(description = "Path of the WebSocket endpoint; default is the discovered GraphQL one")]
        path: Option<String>,
        #[serde(default)]
        #[schemars(schema_with = "optional_strings")]
        headers: Option<Strings>,
        #[schemars(description = "False connects without configured auth")]
        #[serde(default = "crate::schemas::yes")]
        use_auth: bool,
        #[schemars(range(min = 1, max = 300_000))]
        #[serde(default = "ten_seconds")]
        timeout_ms: u64,
    }

    struct GenerateGraphql {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "Names of queries, mutations and subscriptions; default is every query")]
        #[serde(default)]
        operations: Vec<String>,
        #[schemars(description = "Also cover every mutation, when operations is empty")]
        #[serde(default)]
        include_mutations: bool,
        #[schemars(description = "Needed only when the API has several GraphQL endpoints")]
        path: Option<String>,
    }
}

fn fifty() -> usize {
    50
}

fn one() -> usize {
    1
}

fn ten_seconds() -> u64 {
    10_000
}

pub fn register(tools: &mut Registry) {
    tools.tool(
        "discover_graphql_schema",
        "Read a GraphQL API's schema by introspection, with the API's configured auth, or from a \
         saved introspection result.",
        ToolAnnotations::new()
            .destructive(false)
            .idempotent(true)
            .open_world(true),
        |DiscoverGraphql {
             api_id,
             path,
             introspection_path,
         }| graphql::discover(api_id, path.as_deref(), introspection_path.as_deref()),
    );
    tools.tool(
        "list_graphql_operations",
        "List a GraphQL API's queries, mutations and subscriptions, with arguments and an example \
         of each.",
        read_only(),
        |ListOperations {
             api_id,
             path,
             search,
             limit,
             offset,
         }| {
            read(|db| {
                graphql::list_operations(
                    db,
                    api_id,
                    path.as_deref(),
                    search.as_deref(),
                    limit,
                    offset,
                )
            })
        },
    );
    tools.tool(
        "execute_graphql",
        "Send a GraphQL query or mutation and report its GraphQL errors. {{variables}} of the \
         active environment can be used.",
        sends(),
        |ExecuteGraphql {
             api_id,
             query,
             variables,
             operation_name,
             path,
             headers,
             use_auth,
         }| {
            graphql::execute(
                api_id,
                Query {
                    path,
                    query,
                    variables,
                    operation_name,
                    headers,
                    use_auth,
                },
            )
        },
    );
    tools.tool(
        "execute_graphql_subscription",
        "Subscribe over a WebSocket (graphql-transport-ws), wait for events and close. Use trigger \
         to cause an event while subscribed.",
        sends(),
        |ExecuteSubscription {
             api_id,
             query,
             variables,
             operation_name,
             connection_params,
             trigger,
             events,
             path,
             headers,
             use_auth,
             timeout_ms,
         }| {
            graphql::subscribe(
                api_id,
                Subscription {
                    query: Query {
                        path,
                        query,
                        variables,
                        operation_name,
                        headers,
                        use_auth,
                    },
                    connection_params,
                    trigger,
                    events,
                    timeout: Duration::from_millis(timeout_ms),
                },
            )
        },
    );
    tools.tool(
        "generate_graphql_tests",
        "Generate test cases for GraphQL operations: valid calls, missing arguments and wrong types. \
         Nothing is saved or sent; save the ones to keep with save_test_suite.",
        read_only(),
        |GenerateGraphql {
             api_id,
             operations,
             include_mutations,
             path,
         }| {
            read(|db| {
                graphql::generate_tests(db, api_id, path.as_deref(), &operations, include_mutations)
            })
        },
    );
}
