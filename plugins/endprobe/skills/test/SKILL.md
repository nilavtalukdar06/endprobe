---
name: test
description: Generate, save and run API tests with Endprobe. Use when asked to test an endpoint, a set of endpoints or an API, or to check that an API still works after a code change.
---

# Test an API with Endprobe

What to test, if given: $ARGUMENTS

1. Find the API with `list_apis`. If it is not registered or has no endpoints, set it up first with `register_api` and `discover_api`.
2. Choose the endpoints:
   - Named in the request: those.
   - "My changes" or nothing named: read the uncommitted changes and the branch's commits, find the routes they affect, and match them with `list_endpoints`. Call `refresh_api_schema` first, because the document may have changed too.
   - The whole API: start with `get_test_coverage` and cover what has no tests.
3. Look for saved tests with `list_test_suites` and reuse them. Otherwise use `generate_test_cases`, or `generate_graphql_tests` for GraphQL. For a flow across endpoints use `generate_workflow_tests`.
4. Read the list of generated cases, and open the ones you are unsure about with `get_generated_tests`. Save them all with their `batch_id`, and name those that do not fit the API in `exclude`. Then change saved cases with `update_test_case`, and add assertions for behavior the document does not state, from the code or the request. Do not weaken an assertion to make it pass.
5. Use `{{$email}}`, `{{$unique}}` or `{{$uuid}}` for values that must be unique. Provide every variable in `requires_variables`: from a setup case that creates the record, or with `set_request_variables`. Add cleanup cases for what the tests create.
6. Say which environment will be used, and get the user's agreement if it is not a local or test server. Tests create and delete records, so ask whether its database can be thrown away if you do not know. Pass `allow_protected` only if the user agreed. Then `run_test_suite`.
7. If something fails, call `analyze_failure`. Fix mistakes in the tests with `update_test_case` and use `rerun_failed_tests`. Leave tests that found a real bug failing.

Report how many passed and failed, each likely API bug with the request that shows it, and what was not tested.
