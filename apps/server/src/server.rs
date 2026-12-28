use std::sync::{Arc, OnceLock};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ErrorData, GetPromptRequestParams, GetPromptResponse,
    Implementation, ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult,
    ListToolsResult, PaginatedRequestParams, PromptsCapability, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, ResourceContents, ServerCapabilities, ServerConfig,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ServerHandler, ServiceExt};
use tokio::runtime::Handle;

use crate::error::{Error, Result};
use crate::tools::register_tools;
use crate::tools::registry::{Registry, failure};
use crate::{prompts, resources};

const INSTRUCTIONS: &str = "Test backend APIs: register one, discover its endpoints, generate and \
    save tests, run them, then analyze failures and compare runs with a baseline. For GraphQL, use \
    discover_graphql_schema and the other graphql tools. A test step can also hold a WebSocket script; try it with \
    execute_websocket. run_load_test repeats a saved test case. create_mock_server stands in for an API, \
    and create_webhook records what is sent to it. Use list_apis \
    to find API IDs, get_api_details for environment IDs and list_test_suites for suite and test \
    case IDs. Run discover_api before the endpoint and generation tools. Pass api_id when \
    executing requests to use stored auth and {{variables}}.";

static NETWORK: OnceLock<Handle> = OnceLock::new();

pub fn network() -> &'static Handle {
    NETWORK.get().expect("the server is running")
}

pub fn run() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    NETWORK.get_or_init(|| runtime.handle().clone());
    let result = runtime.block_on(async {
        let service = Server::new().serve(rmcp::transport::stdio()).await;
        match service {
            Ok(service) => service
                .waiting()
                .await
                .map(|_| ())
                .map_err(|error| error.to_string()),
            Err(rmcp::service::ServerInitializeError::ConnectionClosed(_)) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    });
    std::mem::forget(runtime);
    result.map_err(Error::Internal)
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> std::result::Result<T, ErrorData> {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(Error::Tool(message))) => Err(ErrorData::resource_not_found(message, None)),
        Ok(Err(Error::Internal(message))) => {
            eprintln!("Error in a resource: {message}");
            Err(ErrorData::internal_error(message, None))
        }
        Err(_) => Err(ErrorData::internal_error("It failed unexpectedly", None)),
    }
}

struct Server {
    tools: Arc<Registry>,
}

impl Server {
    fn new() -> Self {
        let tools = register_tools();
        Server {
            tools: Arc::new(tools),
        }
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build();
        capabilities.prompts = prompts::enabled().then(PromptsCapability::default);
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("endprobe", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.definitions()))
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListPromptsResult, ErrorData> {
        if !prompts::enabled() {
            return Ok(ListPromptsResult::default());
        }
        Ok(ListPromptsResult::with_all_items(prompts::list()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<GetPromptResponse, ErrorData> {
        prompts::get(&request).map(GetPromptResponse::Complete)
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListResourcesResult, ErrorData> {
        let resources = off_thread(resources::list).await?;
        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListResourceTemplatesResult, ErrorData> {
        Ok(ListResourceTemplatesResult::with_all_items(
            resources::templates(),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ReadResourceResponse, ErrorData> {
        let uri = request.uri.clone();
        let text = off_thread(move || resources::read(&uri)).await?;
        let contents =
            ResourceContents::text(text, request.uri).with_mime_type(resources::mime_type());
        Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
            vec![contents],
        )))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        let tools = self.tools.clone();
        let call = tokio::task::spawn_blocking(move || {
            tools.call(&request.name, request.arguments.unwrap_or_default())
        });
        let result = call
            .await
            .unwrap_or_else(|_| failure("The tool failed unexpectedly".into()));
        Ok(CallToolResponse::Complete(result))
    }
}
