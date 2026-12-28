// Writes the files that connect Endprobe to each client, from one source.
// Run "npm run integrations" after changing a skill, the version or the Docker
// command. With --check, it changes nothing and fails if a file is out of date.
import {
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const check = process.argv.includes("--check");
const read = (path) => readFileSync(join(root, path), "utf8");

const image = "nilavtalukdar1/endprobe";
const repository = "https://github.com/nilavtalukdar06/endprobe";
const description =
  "Discover, test, load test and mock REST, GraphQL and WebSocket APIs";
const version = read("apps/server/Cargo.toml").match(
  /^version = "(.+)"$/m,
)[1];

function dockerArgs({ folder, prompts = true } = {}) {
  return [
    "run",
    "-i",
    "--rm",
    "--add-host=host.docker.internal:host-gateway",
    "-v",
    "endprobe-data:/data",
    ...(folder ? ["-v", `${folder}:/workspace:ro`] : []),
    ...(prompts ? [] : ["-e", "ENDPROBE_PROMPTS=off"]),
    image,
  ];
}

const server = (options) => ({ command: "docker", args: dockerArgs(options) });
const servers = (options) => ({ mcpServers: { endprobe: server(options) } });

const serveCommand = [
  "docker run -d --name endprobe-serve --restart unless-stopped",
  `-p 127.0.0.1:4010:4010 -p 127.0.0.1:1025:1025 -v endprobe-data:/data ${image} serve`,
].join(" ");

const skillsFolder = "plugins/endprobe/skills";
const skills = readdirSync(join(root, skillsFolder))
  .filter((name) => !name.startsWith("."))
  .sort()
  .map((name) => {
    const [, head, body] = read(`${skillsFolder}/${name}/SKILL.md`).match(
      /^---\n([\s\S]*?)\n---\n([\s\S]*)$/,
    );
    return {
      name,
      description: head.match(/^description: (.+)$/m)[1],
      body: body.trim(),
    };
  });

const json = (value) => `${JSON.stringify(value, null, 2)}\n`;
const files = new Map();

function update(path, change) {
  const manifest = JSON.parse(read(path));
  change(manifest);
  files.set(path, json(manifest));
}

files.set(
  "plugins/endprobe/.mcp.json",
  json(servers({ folder: "${CLAUDE_PROJECT_DIR}", prompts: false })),
);
files.set("plugins/endprobe/.mcp.codex.json", json(servers({ prompts: false })));
files.set(
  "plugins/endprobe/.mcp.cursor.json",
  json(servers({ prompts: false })),
);
for (const client of ["claude", "codex", "cursor"]) {
  update(`plugins/endprobe/.${client}-plugin/plugin.json`, (manifest) => {
    manifest.version = version;
    manifest.description = description;
  });
}

files.set(
  "gemini-extension.json",
  json({
    name: "endprobe",
    version,
    description,
    mcpServers: {
      endprobe: server({ folder: "${workspacePath}", prompts: false }),
    },
  }),
);
for (const { name, description, body } of skills) {
  if (body.includes("'''")) throw new Error(`${name} cannot hold '''`);
  const path = name === "endprobe" ? name : `endprobe/${name}`;
  files.set(
    `commands/${path}.toml`,
    `description = ${JSON.stringify(description)}\nprompt = '''\n${body.replace("$ARGUMENTS", "{{args}}")}\n'''\n`,
  );
}

const local = { type: "local", command: ["docker", ...dockerArgs()] };
files.set(
  "integrations/opencode/opencode.v1.json",
  json({
    $schema: "https://opencode.ai/config.json",
    mcp: { endprobe: { ...local, enabled: true, timeout: 60000 } },
  }),
);
files.set(
  "integrations/opencode/opencode.v2.json",
  json({
    $schema: "https://opencode.ai/config.json",
    mcp: { servers: { endprobe: local } },
  }),
);

files.set(
  "server.json",
  json({
    $schema:
      "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json",
    name: "io.github.nilavtalukdar06/endprobe",
    title: "Endprobe",
    description,
    version,
    repository: { url: repository, source: "github" },
    packages: [
      {
        registryType: "oci",
        identifier: `docker.io/${image}:${version}`,
        transport: { type: "stdio" },
        runtimeArguments: [
          {
            type: "named",
            name: "--add-host",
            value: "host.docker.internal:host-gateway",
            description: "Lets the server reach APIs on this computer",
          },
          {
            type: "named",
            name: "-v",
            value: "endprobe-data:/data",
            description: "Keeps APIs, test suites and results",
          },
        ],
      },
    ],
  }),
);

const config = JSON.stringify(server());
const links = {
  cursor: `https://cursor.com/install-mcp?name=endprobe&config=${encodeURIComponent(Buffer.from(config).toString("base64"))}`,
  vscode: `https://vscode.dev/redirect?url=${encodeURIComponent(
    `vscode:mcp/install?${encodeURIComponent(JSON.stringify({ name: "endprobe", ...server() }))}`,
  )}`,
};
files.set(
  "apps/website/app/lib/integrations.json",
  json({ docker: `docker ${dockerArgs().join(" ")}`, ...links }),
);

const problems = [];
for (const [path, content] of files) {
  const full = join(root, path);
  if (existsSync(full) && readFileSync(full, "utf8") === content) continue;
  if (check) {
    problems.push(`${path} is out of date`);
  } else {
    mkdirSync(dirname(full), { recursive: true });
    writeFileSync(full, content);
    console.log(`wrote ${path}`);
  }
}
for (const entry of readdirSync(join(root, "commands"), { recursive: true })) {
  const path = `commands/${entry.replaceAll("\\", "/")}`;
  if (!path.endsWith(".toml") || files.has(path)) continue;
  if (check) problems.push(`${path} has no skill`);
  else rmSync(join(root, path));
}

// Documentation is written by hand, so its commands are only compared.
const docs = "apps/website/app/content/docs";
const pages = readdirSync(join(root, docs), { recursive: true })
  .filter((path) => path.endsWith(".mdx") && !path.includes("changelog"))
  .map((path) => `${docs}/${path.replaceAll("\\", "/")}`);
const optional = /^(\S+:\/workspace:ro|ENDPROBE_SECRET_KEY|ENDPROBE_PROMPTS=off)$/;
for (const path of ["README.md", "integrations/docker-hub.md", ...pages]) {
  const text = read(path);
  const compare = (words, shown) => {
    const plain = [];
    for (let i = 0; i < words.length; i++) {
      const isOption = words[i] === "-v" || words[i] === "-e";
      if (isOption && optional.test(words[i + 1]?.replaceAll('"', ""))) i++;
      else plain.push(words[i]);
    }
    if (plain.join(" ") !== dockerArgs().join(" ")) {
      problems.push(`${path} has a different Docker command: ${shown}`);
    }
  };
  for (const [shown] of text.matchAll(/docker (run -i .*)/g)) {
    compare(shown.replace(/`.*$/, "").trim().split(/\s+/).slice(1), shown);
  }
  for (const [shown] of text.matchAll(/docker run -d .*serve$/gm)) {
    const usual = shown
      .replace("127.0.0.1:4020:", "127.0.0.1:4010:")
      .replace(/-e ENDPROBE_PUBLIC_URL=\S+ /, "")
      .replace(/--network \S+ /, "");
    if (usual !== serveCommand) {
      problems.push(`${path} has a different serve command: ${shown}`);
    }
  }
  for (const [shown, list] of text.matchAll(
    /\[\s*((?:"docker",\s*)?"run",\s*"-i"[^\]]*)\]/g,
  )) {
    const words = [...list.matchAll(/"([^"]*)"/g)].map((match) => match[1]);
    compare(words[0] === "docker" ? words.slice(1) : words, shown);
  }
  for (const name of ["cursor", "vscode"]) {
    const start = links[name].split("?")[0];
    for (const [shown] of text.matchAll(/https:\/\/[^\s)"']+/g)) {
      if (shown.startsWith(`${start}?`) && shown !== links[name]) {
        problems.push(`${path} has an old install link for ${name}`);
      }
    }
  }
}
if (problems.length > 0) {
  console.error(problems.join("\n"));
  process.exit(1);
}
