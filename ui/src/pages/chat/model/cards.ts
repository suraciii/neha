import { spaceEndpoints } from "@/generated/endpoints";
import type { Card, FileSummary } from "@/shared/api";
import { MAX_FILE_BYTES } from "@/shared/api";
import type { ResolvedTheme } from "@/shared/lib/interaction";
import { resolvedTheme } from "@/shared/lib/interaction";
import { normalizeAppContextText, sanitizeAppContextJson } from "./appContext";

export { externalLink as cardLink } from "@/shared/lib/domain";

// The MCP Apps protocol version the host answers with.
export const CARD_PROTOCOL_VERSION = "2026-01-26";

// Who answers a Card's initialize request, and the capabilities this host
// implements for it. Every Card may put a Message into the Chat and open a safe
// link. A Card that names the MCP server that made it may also call that
// server's tools and read its resources, so only then does the host advertise
// `serverTools` and `serverResources`: a historical Card that names no server
// has nothing to relay to, so it is offered neither.
export const CARD_HOST_INFO = { name: "Neha", version: "1" } as const;

// The one sandbox permission this build knows: an app whose resource declared
// it may write the clipboard while it runs.
export const CARD_PERMISSION_CLIPBOARD_WRITE = "clipboard-write";

export interface CardHostCapabilities {
  message: { text: Record<string, never> };
  openLinks: Record<string, never>;
  serverTools?: Record<string, never>;
  serverResources?: Record<string, never>;
  updateModelContext?: {
    text?: Record<string, never>;
    structuredContent?: Record<string, never>;
  };
}

export function cardHostCapabilities(card: Card): CardHostCapabilities {
  const base: CardHostCapabilities = { message: { text: {} }, openLinks: {} };
  return card.server
    ? {
        ...base,
        serverTools: {},
        serverResources: {},
        // The host keeps text blocks and structured data; the App picks the
        // modality it sends.
        updateModelContext: { text: {}, structuredContent: {} },
      }
    : base;
}

// Whether a Card's resource declared that its app may write the clipboard.
export function cardAllowsClipboardWrite(card: Card): boolean {
  return card.permissions?.includes(CARD_PERMISSION_CLIPBOARD_WRITE) === true;
}

// The text a Card's `ui/update-model-context` request carries. The MCP Apps
// schema names optional content blocks and structured data; the host keeps the
// text blocks, and falls back to the structured data's JSON when the app sent
// no text. An empty answer means there is no state to keep.
export function cardModelContext(params: Record<string, unknown>): string | null {
  const content = Array.isArray(params.content) ? params.content : [];
  const text = content
    .map((block) => {
      if (!block || typeof block !== "object" || Array.isArray(block)) return "";
      const typed = block as Record<string, unknown>;
      return typed.type === "text" && typeof typed.text === "string" ? typed.text : "";
    })
    .map(normalizeAppContextText)
    .filter((part) => part !== "")
    .join("\n")
    .trim();
  if (text !== "") return text;
  const structured = params.structuredContent;
  if (structured === null || structured === undefined) return null;
  try {
    const json = JSON.stringify(sanitizeAppContextJson(structured));
    if (json === undefined) return null;
    const normalized = normalizeAppContextText(json);
    return normalized === "" ? null : normalized;
  } catch {
    return null;
  }
}

// What a Card's frame may load when the Card names no policy of its own: no
// network at all, its own inline scripts and styles, local blob workers, local
// image and media previews, and data fonts. A Card cannot reach the Space, a
// Model, or another origin under this policy.
export const DEFAULT_CARD_CSP =
  "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; connect-src 'none'; base-uri 'self'; object-src 'none'; worker-src blob:";

// The largest Card document the client reads. A Card's HTML is one File, and
// the Space keeps no File beyond its own limit; the read is guarded so a Card
// that names anything larger never becomes a page.
export const MAX_CARD_BYTES = MAX_FILE_BYTES;

// How tall a Card's frame starts, and the range a Card may ask it to occupy.
export const INITIAL_CARD_HEIGHT = 320;
export const MIN_CARD_HEIGHT = 120;
export const MAX_CARD_HEIGHT = 800;

// How tall a Card's frame may become, as its own size-changed messages ask.
export function clampCardHeight(height: number): number {
  return Math.min(MAX_CARD_HEIGHT, Math.max(MIN_CARD_HEIGHT, Math.round(height)));
}

// A value as plain JSON: the same data with no proxy, getter, or other object a
// structured clone refuses. The host's own state is a Solid store, whose
// objects are proxies; a real browser's postMessage throws a DataCloneError on
// one, even though a test's spy sees nothing. JSON is the wire's own shape, so
// a Card receives exactly the data it would have parsed. A field whose value is
// undefined is left out, as JSON does.
export function plainJson<T>(value: T): T {
  if (value === undefined) return value;
  return JSON.parse(JSON.stringify(value)) as T;
}

// The theme a Card shows: the theme the reader sees, so an app paints with the
// client around it instead of staying on its own default.
export function cardTheme(): ResolvedTheme {
  return resolvedTheme();
}

// The policy a Card's frame runs under: the Card's own policy when it names
// one, else the host's default. The host hands the proxy the Card's raw HTML
// and this policy; the proxy is what prepends the policy meta, so the client
// never parses the document or starts a subresource load before the policy.
export function cardCsp(csp: string | null | undefined): string {
  return csp && csp.trim() !== "" ? csp : DEFAULT_CARD_CSP;
}

// The first `frame-src` directive of a policy, normalized, or null when the
// policy names none or its first rule allows no navigation. The sandbox proxy
// rebuilds only that rule for the app frame's own navigation; every other
// directive stays on the Card's mount message.
function cardFrameSource(csp: string): string | null {
  for (const part of csp.split(";")) {
    const tokens = part.trim().split(/\s+/);
    if (tokens[0]?.toLowerCase() !== "frame-src") continue;
    const sources = tokens.slice(1);
    if (sources.length === 0) return null;
    if (sources.length === 1 && sources[0]?.toLowerCase() === "'none'") return null;
    return ["frame-src", ...sources].join(" ");
  }
  return null;
}

// Where one Card's sandbox proxy is loaded. The route is a fixed page; only
// the policy's first `frame-src` directive travels in the query, so a policy
// too long to put whole in a URL still reaches the proxy's frame rule without
// bloating the request line. A policy that names no `frame-src`, or whose
// first `frame-src` is empty or `'none'`, leaves the proxy blocking every
// navigation of the app's frame, so the query is omitted. The extracted
// directive is percent-encoded as one value, so its spaces and sources never
// split the URL.
export function cardSandboxUrl(csp: string): string {
  const frame = cardFrameSource(csp);
  return frame === null
    ? spaceEndpoints.mcpCardSandbox
    : `${spaceEndpoints.mcpCardSandbox}?csp=${encodeURIComponent(frame)}`;
}

// Reads a Card's HTML from the Space. A File's bytes are the one transfer the
// command surface leaves to same-origin HTTP; the session cookie rides along,
// and no bearer token is ever handed to the frame.
export async function loadCardHtml(file: string, size: number | null): Promise<string> {
  if (size !== null && size > MAX_CARD_BYTES) throw new Error("card-too-large");
  const response = await fetch(spaceEndpoints.filesById(file), {
    credentials: "same-origin",
  });
  if (!response.ok) throw new Error("card-unavailable");
  const header = response.headers.get("content-length");
  const announced = header === null ? null : Number(header);
  if (announced !== null && Number.isFinite(announced) && announced > MAX_CARD_BYTES) {
    throw new Error("card-too-large");
  }
  const html = await response.text();
  // The header may be missing or wrong, so the bytes the client got decide too.
  if (new TextEncoder().encode(html).byteLength > MAX_CARD_BYTES) throw new Error("card-too-large");
  return html;
}

// Whether a value already has the shape of an MCP tool result: a result whose
// content blocks the Card renders as it was sent.
function callResult(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const result = value as Record<string, unknown>;
  return Array.isArray(result.content) ? result : null;
}

// The JSON-RPC params a Card receives as its tool-result notification: the MCP
// tool result shape, with its content blocks and, when the tool answered with
// data, structuredContent. The Space records the MCP server's answer, so a
// result that already is that shape is handed through unchanged; a Card that
// carries only the tool's value is wrapped in it, with a text fallback.
export function cardToolResult(card: Card): Record<string, unknown> {
  const result = card.result ?? null;
  const sent = callResult(result);
  if (sent) {
    const blocks = sent.content as unknown[];
    const hasText = blocks.some((block) => {
      if (!block || typeof block !== "object") return false;
      const typed = block as Record<string, unknown>;
      return typed.type === "text" && typeof typed.text === "string";
    });
    // Every tool result carries a text fallback, so an app that reads only
    // text still gets the answer.
    return hasText
      ? sent
      : {
          ...sent,
          content: [
            { type: "text", text: JSON.stringify(sent.structuredContent ?? null) },
            ...blocks,
          ],
        };
  }
  const text = typeof result === "string" ? result : JSON.stringify(result);
  const structured =
    result !== null && typeof result === "object" && !Array.isArray(result)
      ? (result as Record<string, unknown>)
      : null;
  return structured === null
    ? { content: [{ type: "text", text }] }
    : { content: [{ type: "text", text }], structuredContent: structured };
}

// The user text a Card asks the host to add to the Chat. The card's message may
// sit under `message` or directly in the params; only user text blocks become a
// Message, so a Card cannot put another kind of content in the Chat.
export function cardMessageText(params: Record<string, unknown>): string | null {
  const message =
    params.message && typeof params.message === "object" && !Array.isArray(params.message)
      ? (params.message as Record<string, unknown>)
      : params;
  if (typeof message.role === "string" && message.role !== "user") return null;
  const content = Array.isArray(message.content)
    ? message.content
    : Array.isArray(params.content)
      ? params.content
      : null;
  if (!content) return null;
  const text = content
    .map((block) => {
      if (!block || typeof block !== "object") return "";
      const typed = block as Record<string, unknown>;
      return typed.type === "text" && typeof typed.text === "string" ? typed.text : "";
    })
    .filter((part) => part.trim() !== "")
    .join("\n")
    .trim();
  return text === "" ? null : text;
}

// The Card a record event or a read names, when it names a usable one.
export function readCard(value: unknown): Card | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  if (typeof record.kind !== "string" || record.kind.trim() === "") return null;
  // Preserve absent optional fields as omitted (matching Rust's CardData wire
  // projection with `skip_serializing_if = "Option::is_none"`) while keeping
  // explicit `null` when present, so equal live events and refreshes compare
  // equal under `sameJson` and preserve mounted Card state.
  return {
    kind: record.kind,
    ...(typeof record.file === "string"
      ? { file: record.file }
      : record.file === null
        ? { file: null }
        : {}),
    ...(record.input !== undefined ? { input: record.input } : {}),
    ...(record.result !== undefined ? { result: record.result } : {}),
    ...(typeof record.csp === "string"
      ? { csp: record.csp }
      : record.csp === null
        ? { csp: null }
        : {}),
    ...(typeof record.server === "string" && record.server !== "" ? { server: record.server } : {}),
    ...(Array.isArray(record.permissions)
      ? {
          permissions: record.permissions.filter(
            (permission): permission is string => typeof permission === "string",
          ),
        }
      : {}),
    ...(record.kind === "question" && typeof record.question === "string"
      ? { question: record.question }
      : {}),
  };
}

// A File a Message's Card reads, as the Chat lists it, or null when the list
// does not know it yet.
export function cardFile(
  files: Record<string, FileSummary>,
  id: string | null | undefined,
): FileSummary | null {
  return id ? (files[id] ?? null) : null;
}
