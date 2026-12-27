---
name: endprobe
description: Test a backend API with Endprobe. Use when asked to discover, test or load test a REST or GraphQL API, generate or run API tests, explain API test failures, or find API regressions.
---

# Endprobe

Test the user's backend API with the tools of the `endprobe` MCP server. If they are missing, say that the server is not connected and that Docker must be running with the `nilavtalukdar1/endprobe` image.

The request, if one was given: $ARGUMENTS

Without a request, call `list_apis`, say what is registered, and ask what to test.

1. **Register.** Look for the API with `list_apis` before calling `register_api`. In Docker, an API on this computer is at `http://host.docker.internal:<port>`, not `localhost`.
2. **Discover.** Use `discover_api` for REST and `discover_graphql_schema` for GraphQL. If the document is only in the repository and `spec_path` cannot reach it, pass its text as `spec_document`.
3. **Sign in.** Use `configure_auth`, or a setup case that logs in. Ask for credentials instead of guessing them.
4. **Write tests.** Generate cases, set the variables they require, and keep the useful ones with `save_test_suite`.
5. **Run.** Use `run_test_suite`, then `analyze_failure` if something failed. Report likely API bugs apart from mistakes in the test setup.
6. **Compare.** Offer `create_baseline` after a good run, and use `detect_regressions` on later ones.

Tests and load tests send real requests that can change data. Confirm the target before the first run, and never use production without the user's clear consent.
