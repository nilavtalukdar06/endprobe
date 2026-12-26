import { openai } from "@ai-sdk/openai";
import { Hono } from "hono";
import { cors } from "hono/cors";
import { HTTPException } from "hono/http-exception";
import { chatRoute } from "./chat.js";
import { modelGuard } from "./guard.js";
import { chatLimiter } from "./limit.js";
import { qdrantDocs } from "./search.js";

const allowedOrigins = (process.env.ALLOWED_ORIGINS ?? "")
  .split(",")
  .map((origin) => origin.trim().replace(/\/$/, ""))
  .filter(Boolean);

const app = new Hono();

app.use(
  "/chat",
  cors({
    origin: allowedOrigins.length ? allowedOrigins : "*",
    allowMethods: ["POST"],
    allowHeaders: ["Content-Type"],
    maxAge: 86400,
  }),
);

// Browsers always send the page's origin. Scripts can leave it out or fake it,
// so the rate limits are what protects against those.
app.use("/chat", async (c, next) => {
  const origin = c.req.header("Origin");
  if (allowedOrigins.length && !(origin && allowedOrigins.includes(origin))) {
    return c.json({ error: "This site may not use the chatbot" }, 403);
  }
  await next();
});

app.get("/", (c) => c.json({ name: "api-testing-mcp" }));

app.get("/health", (c) => c.json({ status: "ok" }));

app.route(
  "/chat",
  chatRoute({
    model: openai("gpt-6-luna"),
    docs: qdrantDocs,
    limit: chatLimiter,
    guard: modelGuard(openai("gpt-6-luna")),
  }),
);

app.notFound((c) => c.json({ error: "Not found" }, 404));

app.onError((error, c) => {
  if (error instanceof HTTPException) return error.getResponse();
  console.error(error);
  return c.json({ error: "Internal server error" }, 500);
});

export default app;
