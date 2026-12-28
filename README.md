<img src="apps/website/public/favicon.svg" alt="Endprobe logo" width="72">

# Endprobe

**Let your coding agent test your backend API.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Docker image](https://img.shields.io/docker/v/nilavtalukdar1/endprobe/latest?label=docker)](https://hub.docker.com/r/nilavtalukdar1/endprobe)
[![Docker pulls](https://img.shields.io/docker/pulls/nilavtalukdar1/endprobe)](https://hub.docker.com/r/nilavtalukdar1/endprobe)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange)](https://rustup.rs)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen)](CONTRIBUTING.md)

An [MCP](https://modelcontextprotocol.io) server that lets AI coding agents test
backend APIs. It reads an API's OpenAPI or Swagger document, generates test
cases, runs them, explains the failures and compares runs to find regressions.

It is a free, open source, single Rust program with an embedded SQLite database. It works with
Claude Code, Codex and any other MCP client that can start a local server.

In MCP clients, the server and plugin are listed as `endprobe`. If you installed
it as `api-testing`, see [Moving from api-testing](#moving-from-api-testing).

> [!WARNING]
> Tests send real requests, including `POST`, `PUT` and `DELETE`. Point it at a
> development or staging environment, not at production.

## Try it

With Docker running, install the Claude Code plugin:

```sh
claude plugin marketplace add nilavtalukdar06/endprobe
claude plugin install endprobe@endprobe
```

Then ask your agent:

> /endprobe:setup my API at `http://host.docker.internal:8000`

> /endprobe:test the orders endpoints

Other clients are under [Installation](#installation).

## Contents

- [Features](#features)
- [How it works](#how-it-works)
- [Installation](#installation)
- [Commands](#commands)
- [Quick start](#quick-start)
- [Writing and running tests](#writing-and-running-tests)
- [Mock servers, webhooks and emails](#mock-servers-webhooks-and-emails)
- [Tool reference](#tool-reference)
- [Configuration](#configuration)
- [Data and backups](#data-and-backups)
- [Security](#security)
- [Troubleshooting](#troubleshooting)
- [Limits](#limits)
- [Contributing](#contributing)
- [License](#license)

## Features

- **Discovery** from OpenAPI 3.x and Swagger 2.0 documents, in JSON or YAML, at a
  URL or in a local file.
- **GraphQL**: schema discovery, queries and generated tests.
- **Test generation** for successful calls, edge cases, security checks and
  multi-step workflows.
- **Test runs** with setup and cleanup phases, assertions, and values passed from
  one step to the next.
- **File uploads** with multipart forms.
- **Load tests** with several users, response time percentiles and thresholds.
- **Mock servers** that stand in for an API, remember records and simulate errors.
- **WebSockets and GraphQL subscriptions** tested with a script of messages.
- **Webhooks** that are received, checked and replayed.
- **Analysis** that separates likely API defects from mistakes in the test setup.
- **Regression detection** against a saved baseline.
- **Reports and exports** in Markdown, JSON, JUnit XML and Postman v2.1.
- **Secret handling**: secrets are encrypted at rest and masked in results.

## How it works

```mermaid
flowchart LR
    Agent["Claude Code, Codex<br>or another MCP client"] <-->|MCP over stdio| Server[Endprobe]
    Server <-->|HTTP| API[Your API]
    Server <--> Data[(SQLite database,<br>encryption key, reports)]
```

The client starts the server when it needs it and talks to it over standard input
and output. This server opens no network port. Mock servers and webhooks need a
[second container](#mock-servers-and-webhooks) that does.

## Installation

You need [Docker](https://www.docker.com) running.

| Client         | Install                                                                                                                                                                                                                                                                                                                                                                                                                        |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Claude Code    | [Plugin](#claude-code)                                                                                                                                                                                                                                                                                                                                                                                                         |
| Codex          | [Plugin](#codex)                                                                                                                                                                                                                                                                                                                                                                                                               |
| Claude Desktop | [Settings file](#other-mcp-clients)                                                                                                                                                                                                                                                                                                                                                                                            |
| Cursor         | [Install link](https://cursor.com/install-mcp?name=endprobe&config=eyJjb21tYW5kIjoiZG9ja2VyIiwiYXJncyI6WyJydW4iLCItaSIsIi0tcm0iLCItLWFkZC1ob3N0PWhvc3QuZG9ja2VyLmludGVybmFsOmhvc3QtZ2F0ZXdheSIsIi12IiwiZW5kcHJvYmUtZGF0YTovZGF0YSIsIm5pbGF2dGFsdWtkYXIxL2VuZHByb2JlIl19)                                                                                                                                                       |
| VS Code        | [Install link](https://vscode.dev/redirect?url=vscode%3Amcp%2Finstall%3F%257B%2522name%2522%253A%2522endprobe%2522%252C%2522command%2522%253A%2522docker%2522%252C%2522args%2522%253A%255B%2522run%2522%252C%2522-i%2522%252C%2522--rm%2522%252C%2522--add-host%253Dhost.docker.internal%253Ahost-gateway%2522%252C%2522-v%2522%252C%2522endprobe-data%253A%252Fdata%2522%252C%2522nilavtalukdar1%252Fendprobe%2522%255D%257D) |
| Gemini CLI     | `gemini extensions install https://github.com/nilavtalukdar06/endprobe`                                                                                                                                                                                                                                                                                                                                                        |
| OpenCode       | Copy [these settings](integrations/opencode)                                                                                                                                                                                                                                                                                                                                                                                   |
| Others         | [Settings file](#other-mcp-clients)                                                                                                                                                                                                                                                                                                                                                                                            |

The first start downloads the image, about 80 MB. If your client gives up waiting,
run `docker pull nilavtalukdar1/endprobe` once and reconnect.

### Claude Code

```sh
claude plugin marketplace add nilavtalukdar06/endprobe
claude plugin install endprobe@endprobe
```

The plugin adds the server, the [commands](#commands) and an `api-tester` agent. The
server can read the files of the project you are in, but not change them.

To add only the server:

```sh
claude mcp add --scope user endprobe -- docker run -i --rm --add-host=host.docker.internal:host-gateway -v endprobe-data:/data nilavtalukdar1/endprobe
```

Use one of the two, not both.

### Codex

```sh
docker pull nilavtalukdar1/endprobe
codex plugin marketplace add nilavtalukdar06/endprobe
codex plugin add endprobe@endprobe
```

To add only the server:

```sh
codex mcp add endprobe -- docker run -i --rm --add-host=host.docker.internal:host-gateway -v endprobe-data:/data nilavtalukdar1/endprobe
```

Codex stops waiting for a tool after 60 seconds. Test runs return after 30 seconds by
default and continue in the background. Raise `tool_timeout_sec` in
`~/.codex/config.toml` if you ask for a longer `wait_seconds`, which can be up to 300.

### Other MCP clients

Any client that starts stdio servers will work. Most use this form:

```json
{
  "mcpServers": {
    "endprobe": {
      "command": "docker",
      "args": [
        "run",
        "-i",
        "--rm",
        "--add-host=host.docker.internal:host-gateway",
        "-v",
        "endprobe-data:/data",
        "nilavtalukdar1/endprobe"
      ]
    }
  }
}
```

The Docker options matter:

| Option                                         | Why                                                           |
| ---------------------------------------------- | ------------------------------------------------------------- |
| `-i`                                           | Required. The client talks to the server over standard input  |
| `--rm`                                         | Removes the container when the client disconnects             |
| `--add-host=host.docker.internal:host-gateway` | Lets the server reach your computer on Linux                  |
| `-v endprobe-data:/data`                       | Keeps your data. Without it, everything is lost on disconnect |

### Build it yourself

```sh
git clone https://github.com/nilavtalukdar06/endprobe.git
cd endprobe
docker build -t nilavtalukdar1/endprobe .   # the image
cargo build --release                       # or the program, to work on the server
```

The program needs Rust 1.89 or newer to build, and is then `target/release/endprobe`. It keeps its data in the root of the
repository it was built from, unless you set [`ENDPROBE_DATA_DIR`](#configuration).

### Updating

Run `docker pull nilavtalukdar1/endprobe` and restart your client. If you use mock servers or webhooks, run `docker rm -f endprobe-serve` and start it again. For the Claude Code plugin, also run
`claude plugin marketplace update endprobe` and `claude plugin update endprobe@endprobe`.
Your data is kept, and the database is upgraded if needed.

### Moving from api-testing

The server and plugin used to be called `api-testing`, and kept their data in a Docker volume called `api-testing-data`. To move:

1. Close your MCP clients and update, as above.
2. Copy your data. The old volume is not changed:

   ```sh
   docker run --rm --entrypoint cp -v api-testing-data:/old:ro -v endprobe-data:/data nilavtalukdar1/endprobe -a /old/. /data/
   ```

3. Remove the old installation. For the Claude Code plugin:

   ```sh
   claude plugin uninstall api-testing@api-testing-mcp
   claude plugin marketplace remove api-testing-mcp
   ```

   If you added the server yourself, use `claude mcp remove api-testing` or
   `codex mcp remove api-testing`.

4. Install `endprobe` as shown above, and rename the tools in your permission
   settings.

The settings variables now start with `ENDPROBE_`. The old names, which start with
`API_TESTING_MCP_`, still work.

### Permissions

Claude Code asks before it calls a tool. To allow tools in advance, add them to
`permissions.allow` in your settings. Their names depend on how you installed the
server:

| Installed as | Tool name                                  |
| ------------ | ------------------------------------------ |
| Plugin       | `mcp__plugin_endprobe_endprobe__list_apis` |
| MCP server   | `mcp__endprobe__list_apis`                 |

Allow read-only tools first. Tools that run requests can change data in your API.

## Commands

Ask in plain words, or start a common job with a command:

| Command                 | What it does                                                                |
| ----------------------- | --------------------------------------------------------------------------- |
| `/endprobe`             | Shows your APIs, or picks the right job for your request                    |
| `/endprobe:setup`       | Registers an API, finds its document and sets up its login                  |
| `/endprobe:test`        | Generates, saves and runs tests for endpoints you name, or for your changes |
| `/endprobe:security`    | Checks authentication and access to other users' data                       |
| `/endprobe:load`        | Measures response times with several users                                  |
| `/endprobe:mock`        | Runs a stand-in for an API, with errors and delays on request               |
| `/endprobe:websocket`   | Tests WebSockets and GraphQL subscriptions                                  |
| `/endprobe:webhooks`    | Receives webhooks, checks what they contain and replays them                |
| `/endprobe:debug`       | Explains a failing test and finds the cause in the code                     |
| `/endprobe:regressions` | Saves a baseline, or compares with one                                      |

Claude Code, Gemini CLI and OpenCode use these names. In Codex they are skills, and
other clients offer them as MCP prompts. The server also offers its data as MCP
resources, such as `endprobe://apis`.

## Quick start

Ask your agent in plain words. The tools it uses are shown in brackets.

1. > Register my API at `http://host.docker.internal:8000` as "shop", with a
   > development environment.

   (`register_api`, `register_environment`)

2. > Discover its endpoints.

   (`discover_api`, `list_endpoints`)

3. > Use this bearer token for requests: …

   (`configure_auth`)

4. > Generate happy path, edge case, security and behavior tests for the orders
   > endpoints, and save them as a suite called "orders". Then fuzz them.

   (`generate_test_cases`, `generate_behavior_tests`, `save_test_suite`, `fuzz_endpoint`)

5. > Run the suite and explain any failures.

   (`run_test_suite`, `analyze_failure`)

6. > Save this run as a baseline.

   (`create_baseline`)

7. After you change your API:

   > Run the suite again and tell me what regressed.

   (`run_test_suite`, `detect_regressions`)

With a native binary, use `http://localhost:8000` in step 1.

## Writing and running tests

### Variables

`{{name}}` in a URL, header or body is replaced by an environment variable or by a
value extracted from an earlier step. `{{name|json}}` keeps the value's type, such
as a number. Generated tests ask for the values they need, for example
`{{product_id}}`.

### Setup and cleanup

A test case has a `phase`: `test` (the default), `setup` or `cleanup`.

- Setup cases run first. Every test can use the values they extract, such as a
  token or the ID of a new record. If one fails, no tests run.
- Cleanup cases run last, even after a failure or a stop. They can use all
  extracted values.
- Tests do not see each other's values.
- A setup case that logs in needs `use_auth: false` if the environment's auth uses
  the token it fetches.
- If the server exits during a run, cleanup does not happen. The run is marked as
  cancelled the next time a server starts with no other one open. A container is
  removed when its client disconnects, so let runs finish first.

### Authentication

`configure_auth` sets the authentication of an API's active environment.
Supported types are bearer token, API key (header, query or cookie), basic and OAuth 2.0
client credentials. For sign-in pages, get a token first or log in from a setup
case. Give a login a name, such as `other_user`, to test with several accounts.

## Mock servers, webhooks and emails

They need a server that keeps running when your client is closed. Start it once:

```sh
docker run -d --name endprobe-serve --restart unless-stopped -p 127.0.0.1:4010:4010 -p 127.0.0.1:1025:1025 -v endprobe-data:/data nilavtalukdar1/endprobe serve
```

Only your own computer can reach it, at `http://localhost:4010`. Then ask your agent:

> Mock the shop API, so that I can build the frontend against it.

> Check that a paid order sends a webhook with the order's ID.

> Sign up, read the code from the email, and confirm the account.

For emails, set the SMTP server of your API's test configuration to `localhost`, port
1025, without encryption. Nothing is delivered to anyone.

Services on the internet cannot reach your computer without a tunnel. The
[documentation](https://endprobe.vercel.app/docs/testing/mock-servers) explains all three.

## Tool reference

There are 80 tools.

| Area                  | Tools                                                                                                                                                                                                                            |
| --------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| APIs and environments | `register_api` `update_api` `unregister_api` `list_apis` `get_api_details` `register_environment` `update_environment` `switch_environment` `delete_environment`                                                                 |
| Discovery             | `discover_api` `refresh_api_schema` `list_endpoints` `inspect_endpoint` `get_api_schema`                                                                                                                                         |
| Requests              | `execute_request` `execute_batch_requests` `execute_websocket` `configure_auth` `set_request_variables` `delete_request_variable` `extract_response_variables` `get_execution_details`                                                               |
| GraphQL               | `discover_graphql_schema` `list_graphql_operations` `execute_graphql` `execute_graphql_subscription` `generate_graphql_tests`                                                                                                                                   |
| Load testing          | `run_load_test` `get_load_test_results` `list_load_tests` `stop_load_test`                                                                                                                                                       |
| Mock servers          | `create_mock_server` `list_mock_servers` `set_mock_response` `reset_mock_server` `delete_mock_server` `list_received_requests` `get_received_request`                                                                            |
| Webhooks, emails         | `create_webhook` `list_webhooks` `wait_for_webhook` `replay_webhook` `delete_webhook` `wait_for_email`                                                                                                                                            |
| Writing tests         | `generate_test_cases` `generate_edge_cases` `generate_security_tests` `generate_behavior_tests` `generate_workflow_tests` `fuzz_endpoint` `get_generated_tests` `save_test_suite` `add_test_cases` `list_test_suites` `get_test_case` `update_test_case` `delete_test_case` `delete_test_suite` `get_test_coverage` |
| Running tests         | `run_test_suite` `run_test_case` `run_test_scenario` `rerun_failed_tests` `stop_test_execution` `get_test_results` `list_test_executions` `clear_history`                                                                        |
| Validation            | `validate_response_schema` `assert_response` `compare_responses` `validate_api_contract`                                                                                                                                         |
| Analysis              | `analyze_failure` `get_failure_details` `create_baseline` `delete_baseline` `detect_regressions` `generate_test_report`                                                                                                          |
| Export                | `export_postman_collection` `export_test_results` `get_test_summary`                                                                                                                                                             |

Your MCP client shows each tool's description and parameters.

## Configuration

| Variable              | Purpose                                             | Default                                                                                                                                                          |
| --------------------- | --------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ENDPROBE_DATA_DIR`   | Folder for the database, encryption key and reports | `/data` in the Docker image. For a native binary, the root of the repository it was built from, or the system's application data folder if that no longer exists |
| `ENDPROBE_FILES_DIR`  | Folder that spec files and uploads may be read from | `/workspace` in the Docker image. For a native binary, the folder that the client starts it in                                                                   |
| `ENDPROBE_SECRET_KEY` | Fernet key that encrypts stored secrets             | Created in `.secret.key` in the data folder                                                                                                                      |
| `ENDPROBE_LISTEN`     | Address for `endprobe serve`                        | `127.0.0.1:4010`. `0.0.0.0:4010` in the Docker image                                                                                                             |
| `ENDPROBE_SMTP_LISTEN` | Address where `endprobe serve` receives emails, or `off` | `127.0.0.1:1025`. `0.0.0.0:1025` in the Docker image |
| `ENDPROBE_PUBLIC_URL` | URL that others reach `endprobe serve` at           | `http://localhost:` and the port                                                                                                                                 |
| `ENDPROBE_PROMPTS`    | Set to `off` to hide the server's prompts           | On                                                                                                                                                               |

Set variables for a native binary like this:

```sh
claude mcp add --scope user endprobe --env ENDPROBE_DATA_DIR="$HOME/.endprobe" -- /absolute/path/to/endprobe
```

```sh
codex mcp add endprobe --env ENDPROBE_DATA_DIR="$HOME/.endprobe" -- /absolute/path/to/endprobe
```

With Docker, add `-e ENDPROBE_SECRET_KEY` before the image name to pass the
variable through from your client's environment.

### Files

The server reads files, such as an OpenAPI document or a file to upload, from one
folder only. A native binary uses the folder your client starts it in. A container
sees no files until you mount your project at `/workspace`. In your project's
folder:

```sh
claude mcp add endprobe -- docker run -i --rm --add-host=host.docker.internal:host-gateway -v endprobe-data:/data -v "$PWD":/workspace:ro nilavtalukdar1/endprobe
```

This keeps the folder you ran it in, so leave out `--scope user` and run it once in
each project. The Claude Code plugin and the
Gemini CLI extension mount the current project for you.

## Data and backups

The data folder holds:

| File                      | Contents                                      |
| ------------------------- | --------------------------------------------- |
| `app.db`                  | APIs, environments, specs, suites and results |
| `.secret.key`             | The key for stored secrets                    |
| `reports/`                | Reports and exports                           |
| `app.before-<version>.db` | A copy made before a database upgrade         |

The server creates and upgrades the database when it starts, so an upgrade needs
no extra step. To upgrade only, start the image without `-i`:

```sh
docker run --rm -v endprobe-data:/data nilavtalukdar1/endprobe
```

To copy the data out of the Docker volume, for a backup or to read a report:

```sh
docker create --name endprobe-backup -v endprobe-data:/data nilavtalukdar1/endprobe
docker cp endprobe-backup:/data ./endprobe-backup
docker rm endprobe-backup
```

The copy includes the encryption key, so store it as carefully as a password.

Without `.secret.key`, stored secrets cannot be read.

## Security

- **The agent sends the requests.** It can reach anything your computer or
  container can reach. Review tool calls before you approve them.
- **Secrets** marked as secret are encrypted in the database, not returned by
  tools, and masked in stored requests and responses.
- **The key sits next to the database** by default. Anyone who can read the data
  folder can decrypt the secrets. To keep them apart, supply the key in
  `ENDPROBE_SECRET_KEY`.
- **Credentials stay on their server.** Stored credentials are sent only to the
  environment's own server, and requests do not follow redirects.
- **Files are read from one folder only**, and never the server's own database or
  key. Other files in that folder, such as `.env`, can be uploaded if a request asks
  for them, so check the paths.
- **Responses are untrusted input.** An API's response reaches your agent, so be
  careful with APIs you do not control.

Please report vulnerabilities privately through the repository's Security tab,
not in a public issue.

## Troubleshooting

| Problem                                                       | What to do                                                                                                                  |
| ------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------- |
| The server fails to connect                                   | Check that Docker is running, then run the `docker run` command yourself with `-i`. It should wait for input without errors |
| The first start takes too long                                | The image is being downloaded. Run `docker pull nilavtalukdar1/endprobe`, then reconnect                                    |
| Requests to `localhost` fail under Docker                     | Inside a container, `localhost` is the container. Use `host.docker.internal`                                                |
| `host.docker.internal` fails on Linux                         | The API must listen on an address other than `127.0.0.1`                                                                    |
| Data disappears between sessions                              | Add `-v endprobe-data:/data`                                                                                                |
| "Permission denied" with a folder mounted at `/data` on Linux | Add `--user "$(id -u):$(id -g)"`                                                                                            |
| "This value was stored with a different encryption key"       | Restore the original `.secret.key`, or set the credentials and secrets again                                                |
| Windows cannot run the image                                  | Switch Docker Desktop to Linux containers                                                                                   |

The server writes errors to standard error, which most clients keep in their MCP
logs.

## Limits

- REST, GraphQL and WebSocket only: no Socket.IO, gRPC, MQTT or scheduled runs.
- References from an OpenAPI document to other files are not followed.
- Load tests: up to 50 users and 300 seconds, from your own computer.
- OAuth works with client credentials only.
- YAML documents are read as YAML 1.2, so an unquoted `no` or `on` is text.
- Whole numbers beyond 64 bits may lose precision.

## Contributing

Contributions of all kinds are welcome: bug reports, ideas, documentation and
code. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to set up the project, run
the tests and send a pull request.

- Found a bug or have an idea? [Open an issue](https://github.com/nilavtalukdar06/endprobe/issues).
- Planning a large change? Please open an issue first.
- Found a vulnerability? See [Security](#security).

## License

Endprobe is open source under the [MIT License](LICENSE).
