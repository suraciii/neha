// The URLs a Chat surface may open: the web over TLS, and the loopback
// address a developer runs the Space on. A data:, javascript:, file:, or any
// other scheme is refused, as is a URL that carries another account's
// credentials.
export function externalLink(url: unknown): string | null {
  if (typeof url !== "string") return null;
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  if (parsed.username !== "" || parsed.password !== "") return null;
  if (parsed.protocol === "https:") return parsed.href;
  if (
    parsed.protocol === "http:" &&
    (parsed.hostname === "127.0.0.1" || parsed.hostname === "localhost")
  ) {
    return parsed.href;
  }
  return null;
}
