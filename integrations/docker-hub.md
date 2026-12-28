<!-- Paste this into the overview of the Docker Hub repository. Short description: -->
<!-- Lets AI coding agents discover, test, load test and mock APIs -->

# Endprobe

An MCP server that lets AI coding agents test your backend API. It reads the API's
OpenAPI document or GraphQL schema, generates tests, runs them, explains failures,
measures load and finds regressions. It can also send hundreds of unusual requests to
find crashes, run mock servers, and receive webhooks and emails. It runs on your computer
and needs no account.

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

## Mock servers, webhooks and emails

They need a second container that keeps running:

```sh
docker run -d --name endprobe-serve --restart unless-stopped -p 127.0.0.1:4010:4010 -p 127.0.0.1:1025:1025 -v endprobe-data:/data nilavtalukdar1/endprobe serve
```

Mock servers and webhooks are at `http://localhost:4010`. For emails, set your API's test
SMTP server to `localhost`, port 1025, without encryption. Nothing is delivered to anyone.

## Update

```sh
docker pull nilavtalukdar1/endprobe
docker rm -f endprobe-serve
```

Then reconnect your client, and start the second container again if you use it. Your data
is kept, and is upgraded after a copy is made.

## Tags

| Tag      | What it is                                             |
| -------- | ------------------------------------------------------ |
| `latest` | The newest image                                       |
| `0.1.0`  | The first version. It can still change while it is new |

To stay on exactly one image, use its digest: `nilavtalukdar1/endprobe@sha256:...`

Images are for amd64 and arm64.

Tests send real requests. Use a development or test server.

Source, documentation and issues: https://github.com/nilavtalukdar06/endprobe (MIT license)
