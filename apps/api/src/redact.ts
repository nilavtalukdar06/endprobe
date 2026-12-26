const SECRETS = [
  /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)/g,
  /\beyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]*/g,
  /\b(?:sk|pk|rk)[-_][\w-]{16,}/g,
  /\b(?:gh[pousr]_|github_pat_|glpat-|dckr_pat_|xox[abprs]-)[\w-]{16,}/g,
  /\bAKIA[A-Z0-9]{16}\b/g,
  /(?<=\bBearer\s+)[\w.~+/=-]{20,}/gi,
  /(?<=:\/\/[^\s:/@]+:)[^\s@/]+(?=@)/g,
];

/** Hides common kinds of secrets, so that they are not sent to OpenAI. */
export function redact(text: string): string {
  return SECRETS.reduce((all, secret) => all.replace(secret, "[secret]"), text);
}
