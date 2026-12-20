// The URLs a Chat surface may open: the web over TLS, a loopback dev server,
// and a safe mailto: action. A data:, javascript:, file:, or any other scheme
// is refused, as is a URL that carries another account's credentials.
const MAX_EXTERNAL_LINK_LENGTH = 4096;
// biome-ignore lint/suspicious/noControlCharactersInRegex: ASCII control characters are the boundary this link rule rejects.
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f]/;

function isLoopbackHost(hostname: string): boolean {
  if (hostname === "localhost" || hostname === "127.0.0.1" || hostname === "[::1]") return true;
  return (
    hostname.endsWith(".localhost") &&
    hostname.length > ".localhost".length &&
    !hostname.startsWith(".") &&
    !hostname.includes("..")
  );
}

function isSafeMailto(parsed: URL, raw: string): boolean {
  if (/%0a|%0d|%00/i.test(raw)) return false;
  if (parsed.hostname !== "" || parsed.port !== "") return false;
  const path = parsed.pathname;
  if (path.startsWith("/") || path.startsWith("\\")) return false;
  if (path === "") return parsed.search.length > 1;
  let decodedPath: string;
  try {
    decodedPath = decodeURIComponent(path);
  } catch {
    return false;
  }
  const recipients = decodedPath.split(",");
  for (const recipient of recipients) {
    if (
      recipient === "" ||
      recipient.startsWith("-") ||
      recipient.startsWith("/") ||
      recipient.startsWith("\\") ||
      /\s/.test(recipient) ||
      CONTROL_CHARACTERS.test(recipient)
    ) {
      return false;
    }
  }
  if (parsed.search.length > 1) return true;
  return recipients.every((recipient) => recipient.includes("@"));
}

export function externalLink(url: unknown): string | null {
  if (
    typeof url !== "string" ||
    url.length === 0 ||
    url.length > MAX_EXTERNAL_LINK_LENGTH ||
    CONTROL_CHARACTERS.test(url)
  ) {
    return null;
  }
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  if (parsed.protocol === "mailto:") {
    if (parsed.username !== "" || parsed.password !== "") return null;
    return isSafeMailto(parsed, url) ? parsed.href : null;
  }
  if (parsed.username !== "" || parsed.password !== "") return null;
  if (parsed.protocol === "https:") return parsed.hostname !== "" ? parsed.href : null;
  if (parsed.protocol === "http:" && isLoopbackHost(parsed.hostname)) return parsed.href;
  return null;
}
