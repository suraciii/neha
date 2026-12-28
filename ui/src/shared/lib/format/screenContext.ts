// Pure parser for leading `[Screen context: ...]` blocks emitted by Desktop
// Point and Chat (`formatCompanionContextsPrompt`). Keeps the underlying Chat
// Record unchanged for models, CLI, and external channels while letting the
// Web UI fold bulky captured metadata behind a compact quote-like bar and
// strip raw markup from single-line previews.

export interface ParsedScreenContext {
  header: string;
  url: string | null;
  textPreview: string;
}

export interface ParsedScreenContextMessage {
  contexts: ParsedScreenContext[];
  body: string;
}

const CONTEXT_PREFIX = "[Screen context: ";
const MAX_CONTEXT_BLOCKS = 4;
const HTTP_URL_RE = /^https?:\/\//i;

function parseOneBlock(block: string): ParsedScreenContext | null {
  if (!block.startsWith(CONTEXT_PREFIX)) return null;
  const firstNewline = block.indexOf("\n");
  const firstLine = firstNewline === -1 ? block : block.slice(0, firstNewline);
  if (!firstLine.endsWith("]")) return null;
  const header = firstLine.slice(CONTEXT_PREFIX.length, -1).trim();
  if (header === "") return null;

  const restLines = firstNewline === -1 ? [] : block.slice(firstNewline + 1).split("\n");
  let url: string | null = null;
  let textStart = 0;
  if (restLines.length > 0 && restLines[0]?.startsWith("URL: ")) {
    const candidate = restLines[0].slice(5).trim();
    if (HTTP_URL_RE.test(candidate)) {
      url = candidate;
      textStart = 1;
    }
  }
  const textPreview = restLines.slice(textStart).join("\n").trim();
  return { header, url, textPreview };
}

/**
 * Splits leading Point-and-Chat `[Screen context: ...]` blocks from the user's
 * message body. Returns `null` for ordinary messages so hand-typed brackets are
 * never misclassified.
 */
export function parseScreenContextMessage(text: string): ParsedScreenContextMessage | null {
  if (!text.startsWith(CONTEXT_PREFIX)) return null;
  const normalized = text.replace(/\r\n?/g, "\n");
  const segments = normalized.split("\n\n");
  const contexts: ParsedScreenContext[] = [];
  let idx = 0;
  while (idx < segments.length && contexts.length < MAX_CONTEXT_BLOCKS) {
    const parsed = parseOneBlock(segments[idx] ?? "");
    if (!parsed) break;
    contexts.push(parsed);
    idx += 1;
  }
  if (contexts.length === 0) return null;
  const body = segments.slice(idx).join("\n\n").trim();
  return { contexts, body };
}
