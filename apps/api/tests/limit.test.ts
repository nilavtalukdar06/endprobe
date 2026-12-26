import { afterEach, expect, spyOn, test } from "bun:test";
import {
  clientId,
  createLimiter,
  memoryCounter,
  readDailyLimit,
  redisCounter,
  withFallback,
} from "../src/limit";
import { redact } from "../src/redact";

const servers: { stop: (force?: boolean) => unknown }[] = [];
afterEach(() => servers.splice(0).forEach((server) => server.stop(true)));

function setup(dailyLimit?: number) {
  const clock = { time: Date.UTC(2026, 0, 1) };
  const now = () => clock.time;
  const limit = createLimiter({ count: memoryCounter(now), dailyLimit, now });
  const ask = async (client: string, times: number) => {
    let blocked;
    for (let i = 0; i < times; i++) blocked = await limit(client);
    return blocked;
  };
  return { clock, ask };
}

test("a client can ask 10 questions a minute", async () => {
  const { clock, ask } = setup();
  expect(await ask("a", 10)).toBeUndefined();
  clock.time += 15_000;
  expect((await ask("a", 1))?.retryAfter).toBe(45);
  expect(await ask("b", 1)).toBeUndefined();
  clock.time += 45_000;
  expect(await ask("a", 1)).toBeUndefined();
});

test("a client can ask 50 questions a day", async () => {
  const { clock, ask } = setup();
  for (let i = 0; i < 5; i++) {
    expect(await ask("a", 10)).toBeUndefined();
    clock.time += 60_000;
  }
  expect((await ask("a", 1))?.error).toContain("today's question limit");
  clock.time += 24 * 60 * 60_000;
  expect(await ask("a", 1)).toBeUndefined();
});

test("everyone together has a daily limit, which blocked clients do not use up", async () => {
  const { ask } = setup(12);
  await ask("a", 100);
  expect(await ask("b", 2)).toBeUndefined();
  expect((await ask("c", 1))?.error).toContain("The chatbot has reached");
});

test("a daily limit of 0 turns the chatbot off", async () => {
  expect(await setup(0).ask("a", 1)).toBeDefined();
  expect(readDailyLimit("0")).toBe(0);
  expect(readDailyLimit("")).toBe(300);
  expect(() => readDailyLimit("lots")).toThrow();
  expect(() => readDailyLimit("-1")).toThrow();
});

test("Redis counts and expires in one transaction", async () => {
  const requests: unknown[] = [];
  const server = Bun.serve({
    port: 0,
    async fetch(request) {
      requests.push([
        new URL(request.url).pathname,
        request.headers.get("Authorization"),
        await request.json(),
      ]);
      return Response.json([{ result: 7 }, { result: 1 }]);
    },
  });
  servers.push(server);
  const count = redisCounter(`http://localhost:${server.port}/`, "token");
  expect(await count("key", 60)).toBe(7);
  expect(requests).toEqual([
    [
      "/multi-exec",
      "Bearer token",
      [
        ["INCR", "key"],
        ["EXPIRE", "key", 60],
      ],
    ],
  ]);
});

test("limits still apply when Redis fails", async () => {
  const log = spyOn(console, "error").mockImplementation(() => {});
  const server = Bun.serve({
    port: 0,
    fetch: () => new Response("", { status: 500 }),
  });
  servers.push(server);
  const count = withFallback(
    redisCounter(`http://localhost:${server.port}`, "token"),
    memoryCounter(),
  );
  const limit = createLimiter({ count, dailyLimit: 1 });
  expect(await limit("a")).toBeUndefined();
  expect(await limit("a")).toBeDefined();
  expect(log).toHaveBeenCalled();
  log.mockRestore();
});

test("clients are told apart by address, without storing it", () => {
  const id = (ip: string, header = "x-real-ip") =>
    clientId(new Headers({ [header]: ip }), "secret");
  expect(id("203.0.113.7")).not.toContain("203");
  expect(id("203.0.113.7")).not.toBe(id("203.0.113.8"));
  expect(id("203.0.113.7, 10.0.0.1", "x-forwarded-for")).toBe(
    id("203.0.113.7"),
  );
  expect(id("::ffff:203.0.113.7")).toBe(id("203.0.113.7"));
  expect(id("2001:db8::1")).toBe(id("2001:0db8:0:0:ffff::2"));
  expect(id("2001:db8::1")).not.toBe(id("2001:db8:0:1::1"));
});

test("common secrets are hidden and normal text is not", () => {
  const jwt = `eyJ${"a".repeat(20)}.eyJ${"b".repeat(20)}.${"c".repeat(20)}`;
  expect(redact(`token ${jwt}.`)).toBe("token [secret].");
  expect(redact(`Authorization: Bearer ${"x".repeat(30)}`)).toBe(
    "Authorization: Bearer [secret]",
  );
  expect(redact(`sk-proj-${"x".repeat(30)}`)).toBe("[secret]");
  expect(redact("postgres://me:hunter2@db/shop")).toBe(
    "postgres://me:[secret]@db/shop",
  );
  for (const text of [
    "How do I set a Bearer token with configure_auth?",
    "Use http://host.docker.internal:8000/docs",
    "mcp__plugin_api-testing_api-testing__list_apis",
  ]) {
    expect(redact(text)).toBe(text);
  }
});
