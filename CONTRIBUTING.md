# Contributing to Endprobe

Thank you for helping. Bug reports, ideas, documentation fixes and code are all
welcome.

- **Bugs and ideas:** search the
  [issues](https://github.com/nilavtalukdar06/endprobe/issues) first, then
  open a new one. For a bug, say how to reproduce it, how you run the server and
  which MCP client you use. Leave out tokens and other secrets.
- **Security problems:** report them privately through the repository's Security
  tab, not in a public issue.
- **Large changes:** open an issue before you start, so that we can agree on the
  approach.

## Sending a pull request

1. Fork the repository and create a branch.
2. Make the change, with a test if it changes how the server behaves.
3. Run the checks for the part you changed. They are listed below.
4. Open the pull request, and say what changed and why.

By contributing, you agree that your work is released under the project's
[MIT License](LICENSE).

## Development

The repository is a monorepo: a Cargo workspace for the server and an npm
workspace for the documentation site. Run their commands from the repository
root. The API in `apps/api` is a separate Bun project.

```sh
cargo test
cargo test --test e2e
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

The end-to-end tests start the server against local mock APIs, each with a
temporary data folder. If [Newman](https://github.com/postmanlabs/newman) is on
the `PATH`, an exported Postman collection is run too.

## Layout

```
apps/server/        The MCP server (Rust)
  src/
    tools/          MCP tools, one module per area
    services/       The logic behind them
    schemas/        Inputs and results
    models.rs       Database tables
    db.rs           The database and its upgrades
  migrations/       Database changes
  tests/e2e/        End-to-end tests, one module per area
  tests/data/       The agreed list of tools and database schema
apps/website/       The documentation site
apps/api/           An HTTP API (Hono and Bun), deployed to Vercel
  src/              Routes, and the documentation chatbot
  scripts/          The local server, and indexing the documentation in Qdrant
  tests/            Tests for the routes, the chatbot and the indexing
plugins/            The Claude Code, Codex and Cursor plugin, with the skills
integrations/       Packages for Claude Desktop and OpenCode
commands/           Gemini CLI commands, made from the skills
scripts/            Makes the files for each client
.claude-plugin/     Claude Code marketplace
.agents/plugins/    Codex marketplace
Cargo.toml          Cargo workspace
package.json        npm workspace
Dockerfile          The server's Docker image
```

## Working on the website

The site needs [Node.js](https://nodejs.org) 22.22 or newer. From the repository root:

```sh
npm install
npm run dev         # start the site locally
npm run typecheck
npm run build       # write the static site to apps/website/build/client
npm run format
```

Pages are MDX files in `apps/website/app/content/docs`. The site reads the tool
list and the version number from `apps/server`, so it needs the whole repository
to build.

## Working on the API

`apps/api` is a [Hono](https://hono.dev) app in TypeScript. It needs
[Bun](https://bun.sh) 1.4 or newer, and has its own `bun.lock`, separate from the
npm workspace. The MCP server does not use it, and you do not need it to test
your APIs.

| Route         | Response                                         |
| ------------- | ------------------------------------------------ |
| `GET /`       | The service name                                 |
| `GET /health` | `{"status":"ok"}`                                |
| `POST /chat`  | A streamed answer from the documentation chatbot |

Routes are in `apps/api/src/index.ts`. There is no authentication.

```sh
cd apps/api
bun install
bun run dev         # http://localhost:3000
bun run test
bun run typecheck
```

To deploy it, import the repository in Vercel and set the **Root Directory** to
`apps/api`. The first deployment goes to production. `apps/api/vercel.json`
selects Vercel's Bun runtime, which is in beta. Remove `bunVersion` to use
Node.js instead.

Keep `typeRoots` in `apps/api/tsconfig.json`. Vercel's build cannot find Bun's
types without it.

### Indexing the documentation

A script splits the pages in `apps/website/app/content/docs` into chunks, creates
embeddings with OpenAI's `text-embedding-3-small`, and stores the chunks and the
whole pages in [Qdrant](https://qdrant.tech). It needs Node.js 22.18 or newer. In
`apps/api`:

```sh
cp .env.example .env   # then fill in the keys
bun install
bun run ingest:docs
```

| Variable            | Purpose                                 |
| ------------------- | --------------------------------------- |
| `OPENAI_API_KEY`    | Your OpenAI key                         |
| `QDRANT_URL`        | The address of your Qdrant server       |
| `QDRANT_API_KEY`    | Only if your Qdrant server asks for one |
| `QDRANT_COLLECTION` | Defaults to `api-testing-docs`          |

Pages are split at their headings.
[Chonkie](https://github.com/chonkie-inc/chonkiejs) then splits longer sections
where the meaning changes, and [LangChain](https://js.langchain.com) creates the
embeddings and stores them. Code blocks and tables stay whole. Run the script
again after changing the pages: it replaces what changed and removes what is gone.
The tool reference is not included.

There are two kinds of points, told apart by `metadata.source`. Chunks
(`website-docs`) are small, so that a search is precise. Pages
(`website-docs-pages`) hold a whole page, for the model to read, and are found by
their title, description and headings. The text is in `content`, and the page's
`title`, `description`, `slug` and `url` are in `metadata`. The collection must
use 1536-dimension vectors. The script creates it if it does not exist. The script
is not part of the deployed API.

### Documentation chatbot

The **Ask AI** button on the documentation site opens a chatbot. The site sends
the question to `POST /chat`, which streams an answer from an OpenAI model with
links to its sources. It uses the [AI SDK](https://ai-sdk.dev) and
[AI Elements](https://elements.ai-sdk.dev).

For each question, the model gets:

- A list of every page with its description and headings, and the whole
  introduction, so that it can answer broad questions
- Up to five whole pages that match best. A follow-up question is searched both
  alone and together with the question before it
- A tool to open other pages from the list, which it can use twice before it has
  to answer

To set it up:

1. [Index the documentation](#indexing-the-documentation), so that there is
   something to search.
2. Run `bun run dev` in `apps/api`, and `npm run dev` in the repository root.

When you deploy, set these variables:

| Where                     | Variable                                             | Value                                                                                                                                        |
| ------------------------- | ---------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------- |
| API                       | `OPENAI_API_KEY`                                     | Your key                                                                                                                                     |
| API                       | `QDRANT_URL`, `QDRANT_API_KEY`, `QDRANT_COLLECTION`  | The same as for indexing. The server must be reachable from the internet                                                                     |
| API                       | `UPSTASH_REDIS_REST_URL`, `UPSTASH_REDIS_REST_TOKEN` | Where questions are counted. Vercel's Upstash integration sets `KV_REST_API_URL` and `KV_REST_API_TOKEN`, which work too                     |
| API                       | `ALLOWED_ORIGINS`                                    | The address of the website, such as `https://docs.example.com`. Separate several with commas. If it is empty, every site may use the chatbot |
| API                       | `CHAT_DAILY_LIMIT`                                   | Optional. Questions a day from everyone together. The default is 300, and `0` turns the chatbot off                                          |
| Website, when it is built | `VITE_API_URL`                                       | The address of the API, without a slash at the end                                                                                           |

Without `VITE_API_URL`, the built site has no **Ask AI** button.

The model, `gpt-6-luna`, is set in `apps/api/src/index.ts`, its instructions
and the choice of pages in `apps/api/src/context.ts`, and the request limits in
`apps/api/src/chat.ts`. A question can have up to 2,000 characters, and the model
sees the last 9 messages, or fewer if they are long. The chatbot only knows the
indexed pages, so index them again after changing them. The API keeps them in memory for five minutes. Index
the documentation before you deploy a new version of the API. For the parameters
of a tool, it links to the tool reference.

The introduction is part of every question. If you rename that page, change
`OVERVIEW` in `apps/api/src/context.ts`.

Questions go to OpenAI, with the recent messages, to find the pages and write the
answer. The API does not save conversations, and asks OpenAI not to store them.

#### Limits and costs

Each question costs you money: usually 6,000 to 8,000 input tokens, and more
when the model opens other pages. The API limits how many it answers:

| Limit               | Value                              |
| ------------------- | ---------------------------------- |
| Per visitor         | 10 questions a minute and 50 a day |
| Everyone together   | `CHAT_DAILY_LIMIT` a day           |
| Time for one answer | 90 seconds                         |

Days end at midnight UTC. A question over a limit gets status 429, and does not
reach OpenAI. Visitors are told apart by IP address, which is stored only as a
keyed hash, until a day after their last question.

Set up Redis before you publish the chatbot. Without it, or while it fails, each
instance of the API counts on its own, in memory. Vercel can run many instances
and restarts them often, so the real limits are then higher.

`ALLOWED_ORIGINS` stops other websites from using your chatbot, but a script can
fake its origin. Only the limits, and a spending limit in the OpenAI console,
protect you from scripts. Someone with many addresses can use up the daily limit
for everyone, but not spend more than it allows.

The same model screens each question first, in a separate call, in
`apps/api/src/guard.ts`. Questions that are off topic, try to change the
chatbot's rules or ask for help with an attack get a fixed reply, and never
reach the call that answers. If the check fails or takes more than 5 seconds,
the question goes on, and the answering call's own instructions still apply.
These questions count towards the limits too.

Common kinds of tokens, keys and passwords are removed from messages before they
go to OpenAI. None of this is certain to catch everything.

#### Chatbot problems

| Problem                                                        | What to do                                                                                  |
| -------------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| There is no **Ask AI** button                                  | Set `VITE_API_URL` and build the site again                                                 |
| "The question could not be answered"                           | Check that the API is running, then read its log. A missing or wrong key is the usual cause |
| The API's log says "No pages in" and the collection's name     | Index the documentation, with the same `QDRANT_COLLECTION` as the API                       |
| Answers say the documentation does not cover something it does | Index the documentation again                                                               |
| "The chatbot has reached its limit for today"                  | Raise `CHAT_DAILY_LIMIT` and deploy again, or wait until midnight UTC                       |
| The API answers "This site may not use the chatbot"            | Add the website's address to `ALLOWED_ORIGINS`                                              |
| The API's log says "Rate limits are counted in memory"         | Check the Redis address and token                                                           |

## Changing tools or the database

After changing a tool on purpose, update the agreed list and review the
difference:

```sh
UPDATE_TOOLS=1 cargo test --test e2e tools_are
```

To change the database, work in `apps/server`: add an SQL file to `migrations/`,
list it in `MIGRATIONS` in `src/db.rs`, and update `src/models.rs` and
`tests/data/schema.sql`.

## Working on the integrations

The skills in `plugins/endprobe/skills` are the only copy of the instructions that you
edit. The server offers them as MCP prompts, and a script turns them into commands
for Gemini CLI. The same script writes the version and the Docker command into the
files of every client:

```sh
npm run integrations              # after changing a skill, the version or the command
npm run integrations -- --check   # what CI runs. It compares the documentation too
claude plugin validate .
```

A new skill must also be added to the list in `apps/server/src/prompts.rs`.

## Releasing

1. Set the new version in `apps/server/Cargo.toml`, run `cargo check` and
   `npm run integrations`, and update the changelog.
2. Merge it into `main` once CI has passed.
3. Publish the image to Docker Hub, for both processor types:

   ```sh
   docker buildx build --platform linux/amd64,linux/arm64 \
     -t nilavtalukdar1/endprobe:<version> \
     -t nilavtalukdar1/endprobe:latest --push .
   ```

   The text for its page is in `integrations/docker-hub.md`.

4. Push a tag. GitHub Actions builds the programs and the Claude Desktop extension,
   and makes a draft release. Check it, then publish it:

   ```sh
   git tag v<version> && git push origin v<version>
   ```

5. Update the listing in the [MCP Registry](https://registry.modelcontextprotocol.io),
   which reads `server.json` and checks a label in the image:

   ```sh
   brew install mcp-publisher
   mcp-publisher login github
   mcp-publisher publish
   ```
