export const chatApi: string | undefined =
  import.meta.env.VITE_API_URL ||
  (import.meta.env.DEV ? "http://localhost:3000" : undefined);

export function chatError(error: Error): string {
  try {
    const { error: reason } = JSON.parse(error.message) as { error?: unknown };
    if (typeof reason === "string" && /limit|too many/i.test(reason)) {
      return reason;
    }
  } catch {}
  return "The question could not be answered.";
}
