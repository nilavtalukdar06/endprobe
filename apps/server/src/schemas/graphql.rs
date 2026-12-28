use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::{ExecutionResult, RequestTemplate};
use crate::models::Id;

#[derive(Serialize, JsonSchema)]
pub struct GraphqlDiscovery {
    pub api_id: Id,
    pub path: String,
    pub query_count: usize,
    pub mutation_count: usize,
    pub subscription_count: usize,
    pub type_count: usize,
    #[schemars(description = "False when the schema matches the one already stored.")]
    pub changed: bool,
    pub notes: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct GraphqlArgument {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub required: bool,
    pub description: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct GraphqlOperation {
    #[schemars(description = "query, mutation or subscription")]
    pub kind: String,
    pub name: String,
    pub description: Option<String>,
    pub deprecated: bool,
    pub arguments: Vec<GraphqlArgument>,
    pub return_type: String,
    #[schemars(
        description = "A query with the required arguments, for execute_graphql, or execute_graphql_subscription."
    )]
    pub example_query: String,
    pub example_variables: Value,
}

#[derive(Serialize, JsonSchema)]
pub struct GraphqlOperations {
    pub path: String,
    #[schemars(description = "Number of matching operations, across all pages.")]
    pub total: usize,
    pub operations: Vec<GraphqlOperation>,
}

#[derive(Serialize, JsonSchema)]
pub struct GraphqlResult {
    #[schemars(description = "True when data came back without GraphQL errors.")]
    pub succeeded: bool,
    #[schemars(description = "GraphQL errors, which often arrive with HTTP status 200.")]
    pub graphql_errors: Vec<String>,
    #[serde(flatten)]
    pub result: ExecutionResult,
}

#[derive(Serialize, JsonSchema)]
pub struct GraphqlSubscriptionResult {
    #[schemars(description = "True when every event asked for came without GraphQL errors.")]
    pub succeeded: bool,
    pub graphql_errors: Vec<String>,
    #[schemars(description = "The payload of each event, with its data and errors.")]
    pub events: Vec<Value>,
    #[schemars(description = "The same subscription as the request of a test step, to save.")]
    pub test_request: RequestTemplate,
    #[serde(flatten)]
    pub result: ExecutionResult,
}
