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
3. Look for saved tests with `list_test_suites` and reuse them. Otherwise use `generate_test_cases` for single endpoints and `generate_behavior_tests` for what the API does over several requests, or `generate_graphql_tests` for GraphQL. For a flow you want to describe yourself use `generate_workflow_tests`.
4. Read the list of generated cases, and open the ones you are unsure about with `get_generated_tests`. Save them all with their `batch_id`, and name those that do not fit the API in `exclude`. Then change saved cases with `update_test_case`. Do not weaken an assertion to make it pass.
5. Generated tests know the document, not the rules of the code. If the source is available, read the handler of every chosen endpoint, with the queries and helpers it calls, and add a case with `add_test_cases` for each line that applies:
   - Every condition that refuses a request, and the values just on both sides of it.
   - Every query for one record: does it also filter by the owner or the organization? Use a second account.
   - Every "check, then write": can two requests pass the check at once? Send the step with `parallel`, and assert on `succeeded`.
   - Totals, limits, dates, time zones and rounding: assert on the exact result, computed by hand.
   - States: an action repeated, done in the wrong order, or done on something deleted, expired or used up.
   - Lists: filters, sorting and the edges of pages. Create the records first.
   - Fields taken from the body that the caller should not set, such as a role, an owner, a price or a status.
   - What changes elsewhere: read it back with another request in place of trusting the reply.
   Take the expected result from what the feature is for, not from what the code does. If the two differ, that is a finding.
6. Use `{{$email}}`, `{{$unique}}` or `{{$uuid}}` for values that must be unique. Provide every variable in `requires_variables`: from a setup case that creates the record, or with `set_request_variables`. Add cleanup cases for what the tests create. Do not write helper scripts: for a code or link sent by email use a step with `receive`, for background work `retry_for_seconds`, and for a second account `auth_as`.
7. Say which environment will be used, and get the user's agreement if it is not a local or test server. Tests create and delete records, so ask whether its database can be thrown away if you do not know. Pass `allow_protected` only if the user agreed. Then `run_test_suite`. Its `spec_problems` list responses that differ from the document.
8. Run `fuzz_endpoint` on endpoints that take a body or parameters, and save what it finds with its `batch_id`.
9. If something fails, call `analyze_failure`. Fix mistakes in the tests with `update_test_case` and use `rerun_failed_tests`. Leave tests that found a real bug failing.

Report how many passed and failed, each likely API bug with the request that shows it, and what was not tested.
