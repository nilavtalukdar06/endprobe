use rmcp::model::{Resource, ResourceTemplate};
use serde_json::{Value, json};

use crate::db;
use crate::error::Result;
use crate::models::Id;
use crate::schemas::{ApiDetails, ApiSummary};
use crate::services::{apis, runs, suites};
use crate::tool_error;

const APIS: &str = "endprobe://apis";
const KIND: &str = "application/json";

pub fn list() -> Result<Vec<Resource>> {
    db::read(|db| {
        let mut resources = vec![
            Resource::new(APIS, "apis")
                .with_title("Registered APIs")
                .with_description("Every API registered in Endprobe")
                .with_mime_type(KIND),
        ];
        for api in apis::list_apis(db)? {
            let resource = Resource::new(format!("{APIS}/{}", api.id), api.name)
                .with_description("The API's environments and settings")
                .with_mime_type(KIND);
            resources.push(resource);
        }
        Ok(resources)
    })
}

pub fn templates() -> Vec<ResourceTemplate> {
    [
        ("apis", "An API", "An API's environments and settings"),
        (
            "suites",
            "A test suite",
            "A suite's test cases and baselines",
        ),
        ("runs", "A test run", "A run's results, failures first"),
    ]
    .map(|(kind, title, description)| {
        ResourceTemplate::new(format!("endprobe://{kind}/{{id}}"), kind)
            .with_title(title)
            .with_description(description)
            .with_mime_type(KIND)
    })
    .into()
}

pub fn read(uri: &str) -> Result<String> {
    let unknown = || tool_error!("Unknown resource: {uri}");
    let path = uri.strip_prefix("endprobe://").ok_or_else(unknown)?;
    let found: Value = db::read(|db| {
        let Some((kind, id)) = path.split_once('/') else {
            if path != "apis" {
                return Err(unknown());
            }
            let apis: Result<Vec<_>> = apis::list_apis(db)?
                .iter()
                .map(|api| ApiSummary::new(db, api))
                .collect();
            return Ok(serde_json::to_value(apis?)?);
        };
        let id: Id = serde_json::from_value(json!(id)).map_err(|_| unknown())?;
        Ok(match kind {
            "apis" => serde_json::to_value(ApiDetails::load(db, id)?)?,
            "suites" => serde_json::to_value(suites::describe_suite(db, id)?)?,
            "runs" => serde_json::to_value(runs::results::describe_run(db, id, true)?)?,
            _ => return Err(unknown()),
        })
    })?;
    Ok(found.to_string())
}

pub fn mime_type() -> &'static str {
    KIND
}
