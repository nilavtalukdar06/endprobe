import { createHmac } from "node:crypto";

const MINUTE = 60;
const DAY = 24 * 60 * MINUTE;
const PER_MINUTE = 10;
const PER_DAY = 50;
const DEFAULT_DAILY_LIMIT = 300;
const REDIS_TIMEOUT = 2000;
const MAX_KEYS = 10_000;

/** Adds one to a counter that disappears after some seconds. */
export type Counter = (key: string, seconds: number) => Promise<number>;

export type Blocked = { error: string; retryAfter: number };

/** Counts a question, and says so if it is over a limit. */
export type Limiter = (client: string) => Promise<Blocked | undefined>;

export function memoryCounter(now = Date.now): Counter {
  const counts = new Map<string, { count: number; expires: number }>();
  return async (key, seconds) => {
    if (counts.size >= MAX_KEYS) {
      for (const [old, { expires }] of counts) {
        if (expires <= now()) counts.delete(old);
      }
    }
    const entry = counts.get(key);
    if (entry && entry.expires > now()) return ++entry.count;
    counts.set(key, { count: 1, expires: now() + seconds * 1000 });
    return 1;
  };
}

/** Counts in Upstash Redis, which all instances of the API share. */
export function redisCounter(url: string, token: string): Counter {
  return async (key, seconds) => {
    const response = await fetch(`${url.replace(/\/$/, "")}/multi-exec`, {
      method: "POST",
      headers: { Authorization: `Bearer ${token}` },
      body: JSON.stringify([
        ["INCR", key],
        ["EXPIRE", key, seconds],
      ]),
      signal: AbortSignal.timeout(REDIS_TIMEOUT),
    });
    if (!response.ok) throw new Error(`Redis answered ${response.status}`);
    const [increment] = (await response.json()) as { result?: unknown }[];
    if (typeof increment?.result !== "number") {
      throw new Error("Redis did not return a count");
    }
    return increment.result;
  };
}

/** Uses the second counter while the first one fails, so limits always apply. */
export function withFallback(first: Counter, second: Counter): Counter {
  return async (key, seconds) => {
    try {
      return await first(key, seconds);
    } catch (error) {
      console.error("Rate limits are counted in memory:", error);
      return second(key, seconds);
    }
  };
}

export function createLimiter({
  count,
  dailyLimit = DEFAULT_DAILY_LIMIT,
  now = Date.now,
}: {
  count: Counter;
  dailyLimit?: number;
  now?: () => number;
}): Limiter {
  return async (client) => {
    // The shared limit comes last, so that blocked clients do not use it up.
    const limits = [
      {
        key: `minute:${client}`,
        seconds: MINUTE,
        max: PER_MINUTE,
        error: "Too many questions at once. Try again in a minute.",
      },
      {
        key: `day:${client}`,
        seconds: DAY,
        max: PER_DAY,
        error: "You have reached today's question limit. Try again tomorrow.",
      },
      {
        key: "day:all",
        seconds: DAY,
        max: dailyLimit,
        error: "The chatbot has reached its limit for today. Try again tomorrow.",
      },
    ];
    const time = Math.floor(now() / 1000);
    for (const { key, seconds, max, error } of limits) {
      const window = Math.floor(time / seconds);
      const used = await count(`endprobe:chat:${key}:${window}`, seconds);
      if (used > max) {
        return { error, retryAfter: (window + 1) * seconds - time };
      }
    }
    return undefined;
  };
}

/** An IPv6 user has a whole /64 network, so it counts as one client. */
function network(ip: string): string {
  if (!ip.includes(":")) return ip;
  const mapped = ip.match(/^::ffff:(\d+\.\d+\.\d+\.\d+)$/i);
  if (mapped) return mapped[1]!;
  const [head = "", tail] = ip.toLowerCase().split("::");
  const start = head ? head.split(":") : [];
  const end = tail ? tail.split(":") : [];
  const zeros =
    tail === undefined
      ? []
      : Array(Math.max(8 - start.length - end.length, 0)).fill("0");
  return [...start, ...zeros, ...end]
    .slice(0, 4)
    .map((group) => group.replace(/^0+(?=.)/, ""))
    .join(":");
}

/**
 * Names the client without storing its address. Vercel sets these headers
 * itself. Behind another proxy, make sure that callers cannot set them.
 */
export function clientId(headers: Headers, secret: string): string {
  const ip =
    headers.get("x-real-ip") ??
    headers.get("x-forwarded-for")?.split(",")[0] ??
    "unknown";
  return createHmac("sha256", secret)
    .update(network(ip.trim()))
    .digest("hex")
    .slice(0, 32);
}

export function readDailyLimit(value: string | undefined): number {
  if (!value?.trim()) return DEFAULT_DAILY_LIMIT;
  const limit = Number(value);
  if (!Number.isInteger(limit) || limit < 0) {
    throw new Error("CHAT_DAILY_LIMIT must be a whole number, 0 or more");
  }
  return limit;
}

// Vercel's Upstash integration sets the KV_ names, Upstash itself the others.
const redisUrl =
  process.env.UPSTASH_REDIS_REST_URL || process.env.KV_REST_API_URL;
const redisToken =
  process.env.UPSTASH_REDIS_REST_TOKEN || process.env.KV_REST_API_TOKEN;

export const clientSecret = redisToken || "endprobe";

export const chatLimiter: Limiter = createLimiter({
  count:
    redisUrl && redisToken
      ? withFallback(redisCounter(redisUrl, redisToken), memoryCounter())
      : memoryCounter(),
  dailyLimit: readDailyLimit(process.env.CHAT_DAILY_LIMIT),
});
