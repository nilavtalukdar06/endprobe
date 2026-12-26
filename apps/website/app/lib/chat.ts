export const chatApi: string | undefined =
  import.meta.env.VITE_API_URL ||
  (import.meta.env.DEV ? "http://localhost:3000" : undefined);

/** The API answers a refused question with a reason in JSON. */
export function chatError(error: Error): string {
  try {
    const { error: reason } = JSON.parse(error.message) as { error?: unknown };
    if (typeof reason === "string" && /limit|too many/i.test(reason)) {
      return reason;
    }
  } catch {
    // Not a reason from the API, such as a lost connection.
  }
  return "The question could not be answered.";
}
