<!-- Paste this into the overview of the Docker Hub repository. Short description: -->
<!-- Lets AI coding agents discover, test, load test and mock APIs -->

# Endprobe

An MCP server that lets AI coding agents test your backend API. It reads the API's
OpenAPI document or GraphQL schema, generates tests, runs them, explains failures,
measures load and finds regressions. It also runs mock servers and receives webhooks. It runs on your computer and needs no account.

## Use it

Install the plugin for Claude Code:

```sh
claude plugin marketplace add nilavtalukdar06/endprobe
claude plugin install endprobe@endprobe
```

Or give any MCP client this command:

```sh
docker run -i --rm --add-host=host.docker.internal:host-gateway -v endprobe-data:/data nilavtalukdar1/endprobe
```

`-i` is required, and the `endprobe-data` volume keeps your data. To let the server read
files from your project, add `-v "$PWD":/workspace:ro`. An API on your computer is at
`http://host.docker.internal:<port>`.

## Mock servers and webhooks

They need a second container that keeps running:

```sh
docker run -d --name endprobe-serve --restart unless-stopped -p 127.0.0.1:4010:4010 -p 127.0.0.1:1025:1025 -v endprobe-data:/data nilavtalukdar1/endprobe serve
```

## Tags

| Tag       | What it is                        |
| --------- | --------------------------------- |
| `latest`  | The newest release                |
| `0.1.0`   | One release, which never changes  |

Images are for amd64 and arm64.

Tests send real requests. Use a development or test server.

Source, documentation and issues: https://github.com/nilavtalukdar06/endprobe (MIT license)
