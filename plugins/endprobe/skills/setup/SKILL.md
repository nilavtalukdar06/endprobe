---
name: setup
description: Set up an API in Endprobe. Use when an API must be registered, its OpenAPI document or GraphQL schema found, or its environments, variables and credentials configured before testing.
---

# Set up an API in Endprobe

The request, if one was given: $ARGUMENTS

1. Call `list_apis`. If the API is already registered, continue with what is missing.
2. Find the base URL in the project: the start script, a `.env.example`, the compose file or the README. Check that the API answers with `execute_request`. If the server runs in Docker, use `http://host.docker.internal:<port>` in place of `localhost`.
3. Call `register_api`. Add one environment per server with `register_environment`. Never add production as the active one.
   Ask the user whether the database behind it can be thrown away, because tests create and delete records. A local server may be connected to real data. If it must not change, pass `protected: true`.
4. Read the API's description:
   - REST: `discover_api`. It tries common addresses. For a file in the project, pass `spec_path`, relative to the project folder. If that file cannot be reached, pass its text as `spec_document`.
   - GraphQL: `discover_graphql_schema`.
   - Neither exists: say so. Tests can still be written by hand from the routes in the code.
5. Find out how the API signs users in, from its document and code. Use `configure_auth` for a fixed credential, or plan a setup case that logs in. Ask the user for credentials. Do not search for them in the project, and do not repeat them in your answer.
6. Store other values that tests need with `set_request_variables`, marking secrets as secret.

Finish with the API's name, base URL, number of endpoints, how it signs in, and what is still missing.
