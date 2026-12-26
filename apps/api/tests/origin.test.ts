import { expect, test } from "bun:test";

// The origins are read when the module loads, so each case is its own process.
async function statuses(allowed: string) {
  const script = `
    const { default: app } = await import("./src/index.ts");
    const post = (headers) => app.request("/chat", { method: "POST", headers, body: "{}" });
    const all = [{ Origin: "https://docs.example" }, { Origin: "https://evil.example" }, {}];
    const out = [];
    for (const headers of all) out.push((await post(headers)).status);
    console.log(JSON.stringify(out));`;
  const child = Bun.spawn([process.execPath, "-e", script], {
    cwd: `${import.meta.dir}/..`,
    env: { ...process.env, ALLOWED_ORIGINS: allowed },
  });
  return JSON.parse(await new Response(child.stdout).text());
}

// 400 means that the request got through, and its empty body was refused.
test("only the listed sites may use the chatbot", async () => {
  expect(await statuses("https://docs.example/, http://localhost:5173")).toEqual(
    [400, 403, 403],
  );
});

test("without a list, every site may", async () => {
  expect(await statuses("")).toEqual([400, 400, 400]);
});
