use rmcp::model::ToolAnnotations;

use super::registry::Registry;
use super::{read_only, sends};
use crate::db::read;
use crate::models::Id;
use crate::schemas::{LoadSettings, LoadThresholds};
use crate::services::load;

arguments! {
    struct RunLoad {
        #[schemars(description = "Test case ID from list_test_suites; its steps are repeated")]
        test_case_id: Id,
        #[schemars(description = "Environment to run against; default is the active one")]
        environment_id: Option<Id>,
        #[schemars(description = "Users that repeat the test case at the same time")]
        #[serde(default = "five")]
        #[schemars(range(min = 1, max = 50))]
        virtual_users: usize,
        #[serde(default = "ten")]
        #[schemars(range(min = 1, max = 300))]
        duration_seconds: f64,
        #[schemars(description = "Time over which the users start, as part of duration_seconds")]
        #[serde(default)]
        #[schemars(range(min = 0, max = 299))]
        ramp_up_seconds: f64,
        #[schemars(description = "Limit for all users together; default is as fast as responses come")]
        #[schemars(range(min = 0.1, max = 10000))]
        max_requests_per_second: Option<f64>,
        #[serde(default)]
        thresholds: LoadThresholds,
        #[schemars(description = "How long to wait before returning while the test continues")]
        #[serde(default = "thirty")]
        #[schemars(range(min = 0, max = 300))]
        wait_seconds: f64,
        #[schemars(description = "Needed for a protected environment. Ask the user first")]
        #[serde(default)]
        allow_protected: bool,
    }

    struct OneLoad {
        #[schemars(description = "Load test ID from list_load_tests")]
        load_test_id: Id,
    }

    struct ListLoads {
        #[schemars(description = "ID of a registered API")]
        api_id: Id,
        #[schemars(description = "Only this test case")]
        test_case_id: Option<Id>,
        #[serde(default = "twenty")]
        #[schemars(range(min = 1, max = 100))]
        limit: i64,
    }
}

fn five() -> usize {
    5
}

fn ten() -> f64 {
    10.0
}

fn thirty() -> f64 {
    30.0
}

fn twenty() -> i64 {
    20
}

pub fn register(tools: &mut Registry) {
    tools.tool(
        "run_load_test",
        "Repeat a saved test case with several users at once, and measure response times, \
         throughput and errors. The suite's setup and cleanup cases run once. Sends many real \
         requests: never use it on production or on a server you may not load.",
        sends(),
        |RunLoad {
             test_case_id,
             environment_id,
             virtual_users,
             duration_seconds,
             ramp_up_seconds,
             max_requests_per_second,
             thresholds,
             wait_seconds,
             allow_protected,
         }| {
            let settings = LoadSettings {
                virtual_users,
                duration_seconds,
                ramp_up_seconds,
                max_requests_per_second,
                thresholds,
            };
            load::start(
                test_case_id,
                environment_id,
                settings,
                wait_seconds,
                allow_protected,
            )
        },
    );
    tools.tool(
        "get_load_test_results",
        "Get a load test's status and measurements.",
        read_only(),
        |OneLoad { load_test_id }| read(|db| load::describe(db, load_test_id)),
    );
    tools.list_tool(
        "list_load_tests",
        "List an API's load tests, newest first.",
        read_only(),
        |ListLoads {
             api_id,
             test_case_id,
             limit,
         }| read(|db| load::list(db, api_id, test_case_id, limit)),
    );
    tools.tool(
        "stop_load_test",
        "Stop a running load test and get what it measured. Requests already sent may finish, and \
         the suite's cleanup cases still run.",
        ToolAnnotations::new().destructive(false).idempotent(true),
        |OneLoad { load_test_id }| load::stop(load_test_id),
    );
}
