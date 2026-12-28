macro_rules! arguments {
    ($(struct $name:ident { $($body:tt)* })+) => { $(
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct $name { $($body)* }

        impl crate::tools::registry::Arguments for $name {}
    )+ };
}

mod analysis;
mod apis;
mod arguments;
mod discovery;
mod environments;
mod execution;
mod export;
mod graphql;
mod load;
mod mocks;
pub mod registry;
mod runs;
mod testing;
mod validation;
mod webhooks;

use registry::Registry;
use rmcp::model::ToolAnnotations;

pub fn register_tools() -> Registry {
    let mut tools = Registry::default();
    apis::register(&mut tools);
    environments::register(&mut tools);
    discovery::register(&mut tools);
    execution::register(&mut tools);
    graphql::register(&mut tools);
    testing::register(&mut tools);
    runs::register(&mut tools);
    load::register(&mut tools);
    validation::register(&mut tools);
    analysis::register(&mut tools);
    export::register(&mut tools);
    mocks::register(&mut tools);
    webhooks::register(&mut tools);
    tools
}

fn read_only() -> ToolAnnotations {
    ToolAnnotations::new().read_only(true).open_world(false)
}

fn adds() -> ToolAnnotations {
    ToolAnnotations::new().destructive(false).open_world(false)
}

fn destroys() -> ToolAnnotations {
    ToolAnnotations::new().destructive(true).open_world(false)
}

fn sends() -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(false)
        .destructive(true)
        .open_world(true)
}
