use rmcp::model::ToolAnnotations;
use serde_json::Value;

use super::read_only;
use super::registry::Registry;
use crate::bail;
use crate::db::{read, write};
use crate::error::Result;
use crate::models::Id;
use crate::schemas::{DiscoveryResult, EndpointFilters};
use crate::services::apis::get_api;
use crate::services::spec_fetcher::{fetch_spec, parse_spec, read_spec, saved_file};
use crate::services::{discovery, endpoints};

arguments! {
    struct DiscoverApi {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "Spec URL; defaults to the saved one or common locations")]
        spec_url: Option<String>,
        #[schemars(description = "Path of a spec file, relative to the project folder")]
        spec_path: Option<String>,
        #[schemars(description = "The spec's own text, in JSON or YAML; prefer spec_path for a file")]
        spec_document: Option<String>,
    }

    struct RefreshSchema {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
    }

    struct ListEndpoints {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        filters: Option<EndpointFilters>,
    }

    struct OneEndpoint {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "HTTP method, e.g. GET")]
        method: String,
        #[schemars(description = "Path as written in the spec, e.g. /users/{id}")]
        path: String,
    }
}

fn store(api_id: Id, url: Option<String>, document: Value) -> Result<DiscoveryResult> {
    write(|db| discovery::store_spec(db, api_id, url, document))
}

fn fetch(api_id: Id, urls: Vec<String>) -> Result<DiscoveryResult> {
    let file = urls.first().and_then(|url| saved_file(url));
    let (url, document) = match file {
        Some(path) => read_spec(&path)?,
        None => fetch_spec(urls, |url| discovery::sign_in(api_id, url))?,
    };
    store(api_id, Some(url), document)
}

fn discover(arguments: DiscoverApi) -> Result<DiscoveryResult> {
    let DiscoverApi {
        api_id,
        spec_url,
        spec_path,
        spec_document,
    } = arguments;
    read(|db| get_api(db, api_id))?;
    match (spec_url, spec_path, spec_document) {
        (None, Some(path), None) => {
            let (url, document) = read_spec(&path)?;
            store(api_id, Some(url), document)
        }
        (None, None, Some(text)) => store(api_id, None, parse_spec(&text)?),
        (url, None, None) => fetch(
            api_id,
            read(|db| discovery::discovery_urls(db, api_id, url.as_deref()))?,
        ),
        _ => bail!("Give only one of spec_url, spec_path and spec_document"),
    }
}

pub fn register(tools: &mut Registry) {
    let fetches = ToolAnnotations::new()
        .destructive(false)
        .idempotent(true)
        .open_world(true);
    tools.tool(
        "discover_api",
        "Discover an API's endpoints from its OpenAPI/Swagger document, at a URL, in a file or \
         given as text. If a URL needs a login, the API's configured auth is used.",
        fetches.clone(),
        discover,
    );
    tools.tool(
        "refresh_api_schema",
        "Read the API's spec again from its saved URL or file and report added, removed and changed endpoints.",
        fetches,
        |RefreshSchema { api_id }| {
            fetch(api_id, vec![read(|db| discovery::refresh_url(db, api_id))?])
        },
    );
    tools.tool(
        "list_endpoints",
        "List an API's endpoints, optionally filtered by method, tag or text.",
        read_only(),
        |ListEndpoints { api_id, filters }| {
            read(|db| endpoints::list_endpoints(db, api_id, filters.unwrap_or_default()))
        },
    );
    tools.tool(
        "inspect_endpoint",
        "Get one endpoint's parameters, security, content types and responses.",
        read_only(),
        |OneEndpoint {
             api_id,
             method,
             path,
         }| { read(|db| endpoints::inspect_endpoint(db, api_id, &method, &path)) },
    );
    tools.tool(
        "get_api_schema",
        "Get one endpoint's full request and response schemas.",
        read_only(),
        |OneEndpoint {
             api_id,
             method,
             path,
         }| { read(|db| endpoints::get_api_schema(db, api_id, &method, &path)) },
    );
}
