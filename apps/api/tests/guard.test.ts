import { expect, spyOn, test } from "bun:test";
import { MockLanguageModelV4 } from "ai/test";
import { modelGuard } from "../src/guard";

const model = (text: string) =>
  new MockLanguageModelV4({
    doGenerate: async () => ({
      content: [{ type: "text", text }],
      finishReason: { unified: "stop", raw: "stop" },
      usage: {
        inputTokens: { total: 1, noCache: 1, cacheRead: 0, cacheWrite: 0 },
        outputTokens: { total: 1, text: 1, reasoning: 0 },
      },
      warnings: [],
    }),
  });

const ask = (guard: ReturnType<typeof modelGuard>) =>
  guard(
    [{ role: "user", content: "Hello" }],
    new AbortController().signal,
  );

test("allowed questions go on and others get a reply", async () => {
  expect(await ask(modelGuard(model('{"result":"allow"}')))).toBeUndefined();
  for (const [verdict, reply] of [
    ["off_topic", "only help with Endprobe"],
    ["manipulation", "instructions"],
    ["harmful", "permission to test"],
  ]) {
    const guard = modelGuard(model(`{"result":"${verdict}"}`));
    expect(await ask(guard)).toContain(reply!);
  }
});

test("questions go on when the guard fails", async () => {
  const log = spyOn(console, "error").mockImplementation(() => {});
  expect(await ask(modelGuard(model("nonsense")))).toBeUndefined();
  expect(log).toHaveBeenCalled();
  log.mockRestore();
});
