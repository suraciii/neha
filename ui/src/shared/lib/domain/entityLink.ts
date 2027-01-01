import { createSignal } from "solid-js";
import type { EntityRefKind } from "@/shared/api";
import { httpsOrigin, isLoopbackUrl } from "@/shared/client-apps/model";

// An inline entity link is a path-rootless `neha:<kind>/<uuidv7>` URI. The
// scheme deliberately carries no `//` so it can never be confused with the OS
// deep links (`neha://...`) a shell registers.
const MAX_ENTITY_LINK_LENGTH = 64;
const ENTITY_LINK =
  /^neha:(thread|task|group|board|page|file|bot)\/([0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12})$/;
// Control, zero-width, and bidi characters are never part of an entity link.
// The regex alone would still accept a trailing line terminator through `$`.
const FORBIDDEN_LINK_CHARACTERS =
  // biome-ignore lint/suspicious/noControlCharactersInRegex: these characters are what the link boundary rejects.
  /[\u0000-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/;

// A canonical lowercase UUIDv7 bounded by non-hex, non-hyphen characters.
const BARE_UUIDV7 = /[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}/g;
const HEX_OR_HYPHEN = /[0-9a-fA-F-]/;
const UUID_TEXT = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;
const NEHA_PREFIX = /^neha:/i;
export const BARE_ENTITY_LIMIT = 16;

const CANONICAL_UUID_V7 = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const NEHA_KINDS: ReadonlySet<EntityRefKind> = new Set<EntityRefKind>([
  "thread",
  "task",
  "group",
  "board",
  "page",
  "file",
  "bot",
]);
const TRAILING_URL_PUNCTUATION = /[.,;:!?)\]}。，；：！？）】》]+$/;
const URL_START = /^https?:\/\//i;

export interface EntityLinkTarget {
  kind: EntityRefKind;
  id: string;
}

export type EntityLinkTextSegment = { type: "text"; value: string } | { type: "ref"; id: string };

export interface InlineEntitySplitOptions {
  allowedOrigins: readonly string[];
  bareLimit?: number;
  /** Whether to interpret Markdown code, escapes, and explicit links. Defaults to true. */
  parseMarkdownSyntax?: boolean;
}

export type InlineEntitySegment =
  | { type: "text"; value: string }
  | { type: "code"; value: string }
  | { type: "entityLink"; kind: EntityRefKind; id: string; label?: string }
  | { type: "bareEntityId"; id: string };

// The deployment's configured external HTTPS origin, recorded by the shell so
// every surface builds and recognizes the same Space links without threading a
// deployment prop through each page.
const [currentSpaceExternalOrigin, setCurrentSpaceExternalOrigin] = createSignal<string | null>(
  null,
  { ownedWrite: true },
);

/** Records the signed-in Space's configured external origin for Thread links. */
export function setSpaceExternalOrigin(origin: string | null | undefined): void {
  setCurrentSpaceExternalOrigin(typeof origin === "string" && origin !== "" ? origin : null);
}

/** The configured external origin of the current Space, if any. */
export function spaceExternalOrigin(): string | null {
  return currentSpaceExternalOrigin();
}

/** The origins accepted as this Space's own Thread deep links. */
export function spaceLinkOrigins(): string[] {
  const origins = new Set<string>();
  if (
    typeof window !== "undefined" &&
    typeof window.location?.origin === "string" &&
    window.location.origin !== "null"
  ) {
    origins.add(window.location.origin);
  }
  const external = httpsOrigin(currentSpaceExternalOrigin() ?? undefined);
  if (external !== null) origins.add(external);
  return [...origins];
}

/**
 * Builds the link to copy for one Thread: a stable HTTPS Space deep link when
 * the Space has a non-loopback HTTPS origin, otherwise the permanent internal
 * `neha:thread/<id>` URI.
 */
export function buildThreadLink(
  containerId: string,
  threadId: string,
  allowedOrigin?: string | null,
): string {
  const stableHttpsOrigin = (value: string | null | undefined): string | null => {
    const origin = httpsOrigin(value ?? undefined);
    return origin !== null && !isLoopbackUrl(origin) ? origin : null;
  };
  const origin =
    stableHttpsOrigin(allowedOrigin) ??
    stableHttpsOrigin(typeof window !== "undefined" ? window.location.origin : undefined);
  if (origin !== null) {
    return `${origin}/?chat=${encodeURIComponent(containerId)}&thread=${encodeURIComponent(threadId)}`;
  }
  return formatEntityLink("thread", threadId);
}

function normalizeAllowedOrigin(value: string): string | null {
  try {
    const parsed = new URL(value);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
    if (parsed.pathname !== "/" || parsed.search !== "" || parsed.hash !== "") return null;
    if (parsed.username !== "" || parsed.password !== "") return null;
    return parsed.origin;
  } catch {
    return null;
  }
}

function isCanonicalUuidV7(value: string): boolean {
  return value.length === 36 && CANONICAL_UUID_V7.test(value);
}

function stripTrailingUrlPunctuation(raw: string): string {
  return raw.replace(TRAILING_URL_PUNCTUATION, "");
}

/**
 * Parses one same-origin Space Thread deep link.
 *
 * The URL must match one of `allowedOrigins` (scheme and host compared
 * case-insensitively, port compared exactly), use the root path, carry no
 * fragment, and carry exactly the canonical lowercase UUIDv7 `chat` and
 * `thread` query parameters. Trailing sentence punctuation is ignored.
 */
export function parseSameOriginSpaceLink(
  raw: string,
  allowedOrigins: readonly string[],
): EntityLinkTarget | null {
  if (typeof raw !== "string") return null;
  const candidate = stripTrailingUrlPunctuation(raw);
  if (candidate.length === 0 || candidate.length > 512) return null;
  if (FORBIDDEN_LINK_CHARACTERS.test(candidate) || /\s/.test(candidate)) return null;
  if (candidate.includes("#") || !URL_START.test(candidate)) return null;
  let parsed: URL;
  try {
    parsed = new URL(candidate);
  } catch {
    return null;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
  if (parsed.username !== "" || parsed.password !== "") return null;
  if (parsed.pathname !== "/" || parsed.hash !== "") return null;
  const allowed = new Set<string>();
  for (const origin of allowedOrigins) {
    const normalized = normalizeAllowedOrigin(origin);
    if (normalized !== null) allowed.add(normalized);
  }
  if (!allowed.has(parsed.origin)) return null;
  const query = parsed.search.startsWith("?") ? parsed.search.slice(1) : "";
  if (query === "") return null;
  let chat: string | null = null;
  let thread: string | null = null;
  for (const pair of query.split("&")) {
    const separator = pair.indexOf("=");
    if (separator <= 0) return null;
    const key = pair.slice(0, separator);
    const value = pair.slice(separator + 1);
    if (key === "chat" && chat === null && isCanonicalUuidV7(value)) chat = value;
    else if (key === "thread" && thread === null && isCanonicalUuidV7(value)) thread = value;
    else return null;
  }
  if (chat === null || thread === null) return null;
  return { kind: "thread", id: thread };
}

function isAsciiPunctuation(character: string): boolean {
  const code = character.charCodeAt(0);
  return (
    (code >= 0x21 && code <= 0x2f) ||
    (code >= 0x3a && code <= 0x40) ||
    (code >= 0x5b && code <= 0x60) ||
    (code >= 0x7b && code <= 0x7e)
  );
}

function isInlineTokenStart(text: string, index: number): boolean {
  if (index <= 0) return true;
  const previous = text[index - 1] ?? "";
  return !/[A-Za-z0-9_]/.test(previous);
}

function isUuidBoundaryBefore(text: string, index: number): boolean {
  if (index <= 0) return true;
  const previous = text[index - 1] ?? "";
  return !/[0-9a-fA-F-]/.test(previous);
}

function isUuidBoundaryAfter(text: string, index: number): boolean {
  if (index >= text.length) return true;
  const next = text[index] ?? "";
  return !/[0-9a-fA-F-]/.test(next);
}

function findUnescaped(
  text: string,
  start: number,
  target: string,
  end = text.length,
): number | null {
  let index = start;
  while (index < end) {
    const character = text[index] ?? "";
    if (character === "\\") {
      const next = text[index + 1];
      if (next !== undefined && isAsciiPunctuation(next)) {
        index += 2;
        continue;
      }
    }
    if (character === target) return index;
    index += 1;
  }
  return null;
}

function findPlain(text: string, start: number, target: string, end = text.length): number | null {
  const limit = Math.min(end, text.length);
  for (let index = start; index < limit; index += 1) {
    if (text[index] === target) return index;
  }
  return null;
}

function findCodeSpanClose(text: string, start: number, run: number): number | null {
  let index = start;
  while (index < text.length) {
    if (text[index] === "`") {
      let closing = 0;
      while (text[index + closing] === "`") closing += 1;
      if (closing === run) return index;
      index += closing;
    } else {
      const code = text.codePointAt(index) ?? 0;
      index += code > 0xffff ? 2 : 1;
    }
  }
  return null;
}

function fenceOpen(line: string): { marker: "`" | "~"; length: number } | null {
  let probe = 0;
  while (probe < line.length && probe < 4 && line[probe] === " ") probe += 1;
  if (probe > 3) return null;
  const marker = line[probe];
  if (marker !== "`" && marker !== "~") return null;
  let run = 0;
  while (line[probe + run] === marker) run += 1;
  if (run < 3) return null;
  if (marker === "`" && line.slice(probe + run).includes("`")) return null;
  return { marker, length: run };
}

function fenceCloses(line: string, marker: "`" | "~", length: number): boolean {
  let probe = 0;
  while (probe < line.length && probe < 4 && line[probe] === " ") probe += 1;
  if (probe > 3) return false;
  let run = 0;
  while (line[probe + run] === marker) run += 1;
  if (run < length) return false;
  return line.slice(probe + run).trim() === "";
}

function urlCandidateEnd(text: string, start: number): number {
  let end = start;
  while (end < text.length) {
    const code = text.codePointAt(end) ?? 0;
    const length = code > 0xffff ? 2 : 1;
    const character = text.slice(end, end + length);
    if (isUrlStopCharacter(character)) break;
    end += length;
  }
  return end;
}

function isUrlStopCharacter(character: string): boolean {
  const code = character.codePointAt(0);
  return (
    character === "" ||
    code === undefined ||
    code > 0x7e ||
    /\s/.test(character) ||
    /[<>"'\\]/.test(character) ||
    FORBIDDEN_LINK_CHARACTERS.test(character)
  );
}

function parseBareNehaUriAt(
  text: string,
  index: number,
): { kind: EntityRefKind; id: string; end: number } | null {
  if (!isInlineTokenStart(text, index)) return null;
  if (!text.startsWith("neha:", index)) return null;
  let slash = -1;
  for (let probe = index + 5; probe <= index + 11 && probe < text.length; probe += 1) {
    if (text[probe] === "/") {
      slash = probe;
      break;
    }
  }
  if (slash < 0) return null;
  const kindRaw = text.slice(index + 5, slash);
  if (!NEHA_KINDS.has(kindRaw as EntityRefKind)) return null;
  const idStart = slash + 1;
  const id = text.slice(idStart, idStart + 36);
  if (!isCanonicalUuidV7(id)) return null;
  const afterIndex = idStart + 36;
  const after = text[afterIndex];
  if (after !== undefined && /[A-Za-z0-9_\-/?#]/.test(after)) return null;
  return { kind: kindRaw as EntityRefKind, id, end: afterIndex };
}

function opaqueNehaTokenEnd(text: string, start: number): number {
  let end = start + 5;
  while (end < text.length) {
    const character = text[end] ?? "";
    if (isUrlStopCharacter(character) || /[.,;:!?)\]}。，；：！？）】》]/.test(character)) {
      break;
    }
    end += 1;
  }
  return end;
}

function classifyMarkdownTarget(
  target: string,
  allowedOrigins: readonly string[],
): EntityLinkTarget | null {
  const entity = parseEntityLink(target);
  if (entity !== null) return entity;
  const space = parseSameOriginSpaceLink(target, allowedOrigins);
  if (space !== null) return { kind: "thread", id: space.id };
  return null;
}

/**
 * Splits plain User prose into literal text, verbatim code, explicit or
 * same-origin entity links, and conservative bare UUIDv7 candidates.
 *
 * The scan is linear and never interprets HTML or Markdown formatting beyond
 * explicit `[label](neha:...)` entity links. Fenced code blocks and backtick
 * spans keep their delimiters verbatim. In prose, bare `neha:` URIs win over
 * bare UUIDv7 candidates so a URI never degrades to a half-replaced prefix.
 */
export function splitInlineEntityTokens(
  text: string,
  options: InlineEntitySplitOptions,
): InlineEntitySegment[] {
  if (typeof text !== "string" || text.length === 0) return [{ type: "text", value: text }];
  const allowedOrigins = options.allowedOrigins;
  const parseMarkdownSyntax = options.parseMarkdownSyntax !== false;
  const requestedLimit = Math.floor(options.bareLimit ?? BARE_ENTITY_LIMIT);
  const bareLimit = Number.isFinite(requestedLimit) && requestedLimit > 0 ? requestedLimit : 0;
  const segments: InlineEntitySegment[] = [];
  const seenBare = new Set<string>();
  const unmatchedCodeRuns = new Set<number>();
  let skipBracketsUntil = 0;
  let nextParen: number | null = null;
  let buffer = "";
  let index = 0;
  const flushText = () => {
    if (buffer !== "") {
      segments.push({ type: "text", value: buffer });
      buffer = "";
    }
  };
  const pushText = (value: string) => {
    buffer += value;
  };

  const parseMarkdownLink = (
    open: number,
  ): { target: string; label: string; end: number } | null => {
    if (open < skipBracketsUntil || text[open] !== "[") return null;
    const close = parseMarkdownSyntax
      ? findUnescaped(text, open + 1, "]")
      : findPlain(text, open + 1, "]");
    if (close === null) {
      skipBracketsUntil = text.length;
      return null;
    }
    if (text[close + 1] !== "(") {
      skipBracketsUntil = close + 1;
      return null;
    }
    const searchEnd = Math.min(text.length, close + 2 + 512 + 2);
    let targetClose: number;
    if (nextParen !== null && nextParen >= close + 2 && nextParen <= searchEnd) {
      targetClose = nextParen;
    } else {
      const found = parseMarkdownSyntax
        ? findUnescaped(text, close + 2, ")", searchEnd)
        : findPlain(text, close + 2, ")", searchEnd);
      if (found === null) {
        skipBracketsUntil = close + 1;
        return null;
      }
      nextParen = found;
      targetClose = found;
    }
    const rawSlice = text.slice(close + 2, targetClose);
    if (rawSlice.includes("\n")) {
      skipBracketsUntil = close + 1;
      return null;
    }
    const raw = rawSlice.trim();
    const target =
      raw.startsWith("<") && raw.endsWith(">") ? raw.slice(1, -1) : (raw.split(/\s+/)[0] ?? "");
    return { target, label: text.slice(open + 1, close), end: targetClose + 1 };
  };

  while (index < text.length) {
    if (parseMarkdownSyntax && (index === 0 || text[index - 1] === "\n")) {
      const lineEnd = text.indexOf("\n", index);
      const end = lineEnd < 0 ? text.length : lineEnd;
      const line = text.slice(index, end);
      const opening = fenceOpen(line);
      if (opening !== null) {
        flushText();
        let cursor = lineEnd < 0 ? text.length : lineEnd + 1;
        let codeEnd = text.length;
        while (cursor < text.length) {
          const nextLineEnd = text.indexOf("\n", cursor);
          const nextEnd = nextLineEnd < 0 ? text.length : nextLineEnd;
          const nextLine = text.slice(cursor, nextEnd);
          const after = nextLineEnd < 0 ? text.length : nextLineEnd + 1;
          if (fenceCloses(nextLine, opening.marker, opening.length)) {
            codeEnd = after;
            break;
          }
          cursor = after;
        }
        segments.push({ type: "code", value: text.slice(index, codeEnd) });
        index = codeEnd;
        continue;
      }
    }
    const character = text[index] ?? "";
    if (parseMarkdownSyntax && character === "\\") {
      const next = text[index + 1];
      if (next !== undefined && isAsciiPunctuation(next)) {
        pushText(text.slice(index, index + 2));
        index += 2;
        continue;
      }
      pushText(character);
      index += 1;
      continue;
    }
    if (parseMarkdownSyntax && character === "`") {
      let run = 0;
      while (text[index + run] === "`") run += 1;
      if (!unmatchedCodeRuns.has(run)) {
        const close = findCodeSpanClose(text, index + run, run);
        if (close !== null) {
          flushText();
          const end = close + run;
          segments.push({ type: "code", value: text.slice(index, end) });
          index = end;
          continue;
        }
        unmatchedCodeRuns.add(run);
      }
      pushText(text.slice(index, index + run));
      index += run;
      continue;
    }
    if (character === "!" && text[index + 1] === "[") {
      const link = parseMarkdownLink(index + 1);
      if (link !== null) {
        pushText(text.slice(index, link.end));
        index = link.end;
        continue;
      }
      pushText(character);
      index += 1;
      continue;
    }
    if (character === "[") {
      const link = parseMarkdownLink(index);
      if (link !== null) {
        if (!parseMarkdownSyntax) {
          pushText(text.slice(index, link.end));
          index = link.end;
          continue;
        }
        const target = classifyMarkdownTarget(link.target, allowedOrigins);
        if (target !== null) {
          flushText();
          const segment: InlineEntitySegment = {
            type: "entityLink",
            kind: target.kind,
            id: target.id,
          };
          if (link.label !== "") segment.label = link.label;
          segments.push(segment);
          index = link.end;
          continue;
        }
        pushText(text.slice(index, link.end));
        index = link.end;
        continue;
      }
      pushText(character);
      index += 1;
      continue;
    }
    if (
      (character === "n" || character === "N") &&
      text.slice(index, index + 5).toLowerCase() === "neha:"
    ) {
      if (isInlineTokenStart(text, index)) {
        if (character === "n") {
          const uri = parseBareNehaUriAt(text, index);
          if (uri !== null) {
            flushText();
            segments.push({ type: "entityLink", kind: uri.kind, id: uri.id });
            index = uri.end;
            continue;
          }
        }
        const end = opaqueNehaTokenEnd(text, index);
        pushText(text.slice(index, end));
        index = end;
        continue;
      }
      pushText(character);
      index += 1;
      continue;
    }
    if (
      (character === "h" || character === "H") &&
      isInlineTokenStart(text, index) &&
      URL_START.test(text.slice(index, index + 8))
    ) {
      const end = urlCandidateEnd(text, index);
      const rawCandidate = text.slice(index, end);
      const trimmed = stripTrailingUrlPunctuation(rawCandidate);
      const parsed = parseSameOriginSpaceLink(trimmed, allowedOrigins);
      if (parsed !== null) {
        flushText();
        segments.push({ type: "entityLink", kind: parsed.kind, id: parsed.id });
        index += trimmed.length;
        continue;
      }
      pushText(rawCandidate);
      index = end;
      continue;
    }
    if (bareLimit > 0 && text.length - index >= 36) {
      const code = text.charCodeAt(index);
      const isLowerHex = (code >= 0x30 && code <= 0x39) || (code >= 0x61 && code <= 0x66);
      if (isLowerHex) {
        const id = text.slice(index, index + 36);
        if (
          isCanonicalUuidV7(id) &&
          isUuidBoundaryBefore(text, index) &&
          isUuidBoundaryAfter(text, index + 36)
        ) {
          if (seenBare.has(id) || seenBare.size < bareLimit) {
            if (!seenBare.has(id)) seenBare.add(id);
            flushText();
            segments.push({ type: "bareEntityId", id });
            index += 36;
            continue;
          }
        }
      }
    }
    const codePoint = text.codePointAt(index) ?? 0;
    const step = codePoint > 0xffff ? 2 : 1;
    pushText(text.slice(index, index + step));
    index += step;
  }
  flushText();
  return segments.length === 0 ? [{ type: "text", value: text }] : segments;
}

interface BareMatch {
  start: number;
  end: number;
  id: string;
}

function scanBareMatches(text: string): BareMatch[] {
  if (text.length < 36) return [];
  const pattern = new RegExp(BARE_UUIDV7.source, "g");
  const matches: BareMatch[] = [];
  let match: RegExpExecArray | null = pattern.exec(text);
  while (match !== null) {
    const id = match[0];
    const start = match.index;
    const end = start + id.length;
    const before = start > 0 ? (text[start - 1] ?? "") : "";
    const after = end < text.length ? (text[end] ?? "") : "";
    if (
      (before === "" || !HEX_OR_HYPHEN.test(before)) &&
      (after === "" || !HEX_OR_HYPHEN.test(after))
    ) {
      matches.push({ start, end, id });
    }
    match = pattern.exec(text);
  }
  return matches;
}

/** Parses one exact inline entity link, or null when the URI is not canonical. */
export function parseEntityLink(url: unknown): EntityLinkTarget | null {
  if (typeof url !== "string") return null;
  if (url.length === 0 || url.length > MAX_ENTITY_LINK_LENGTH) return null;
  if (FORBIDDEN_LINK_CHARACTERS.test(url)) return null;
  const match = ENTITY_LINK.exec(url);
  if (match === null) return null;
  const kind = match[1] as EntityRefKind;
  const id = match[2];
  if (id === undefined) return null;
  if (url.length !== "neha:".length + kind.length + 1 + id.length) return null;
  return { kind, id };
}

/** Formats one canonical inline entity link. */
export function formatEntityLink(kind: EntityRefKind, id: string): string {
  return `neha:${kind}/${id}`;
}

/**
 * Whether an author-written link label is safe and readable to show as-is.
 * Empty, UUID-only, target-id, and `neha:` URI labels fall back to the kind or
 * unavailable wording instead of exposing raw identifiers or internal URIs.
 */
export function isReadableEntityLabel(value: string | undefined, id?: string): boolean {
  const trimmed = value?.trim() ?? "";
  if (trimmed === "" || UUID_TEXT.test(trimmed)) return false;
  if (id !== undefined && trimmed === id) return false;
  if (NEHA_PREFIX.test(trimmed) || parseEntityLink(trimmed) !== null) return false;
  return true;
}

/**
 * Finds the canonical lowercase UUIDv7 candidates in prose, bounded by
 * non-hex/non-hyphen characters and deduplicated in first-seen order.
 */
export function findBareEntityIds(text: string, limit = BARE_ENTITY_LIMIT): string[] {
  if (typeof text !== "string" || text.length < 36) return [];
  const cap = Math.floor(limit);
  if (!Number.isFinite(cap) || cap <= 0) return [];
  const seen = new Set<string>();
  const ids: string[] = [];
  for (const match of scanBareMatches(text)) {
    if (seen.has(match.id)) continue;
    seen.add(match.id);
    ids.push(match.id);
    if (ids.length >= cap) break;
  }
  return ids;
}

/**
 * Splits prose into plain text and bare UUIDv7 candidate segments so the
 * renderer can upgrade only the confirmed candidates while leaving the rest of
 * the text, including every newline, character-for-character intact.
 */
export function splitBareEntityIds(
  text: string,
  limit = BARE_ENTITY_LIMIT,
  allowedIds?: ReadonlySet<string>,
): EntityLinkTextSegment[] {
  if (typeof text !== "string" || text.length < 36) return [{ type: "text", value: text }];
  const cap = Math.floor(limit);
  if (!Number.isFinite(cap) || cap <= 0) return [{ type: "text", value: text }];
  const matches = scanBareMatches(text);
  if (matches.length === 0) return [{ type: "text", value: text }];
  const allowed = new Set<string>();
  for (const match of matches) {
    if (allowedIds !== undefined && !allowedIds.has(match.id)) continue;
    if (allowed.has(match.id)) continue;
    if (allowed.size >= cap) break;
    allowed.add(match.id);
  }
  if (allowed.size === 0) return [{ type: "text", value: text }];
  const segments: EntityLinkTextSegment[] = [];
  let cursor = 0;
  for (const match of matches) {
    if (!allowed.has(match.id)) continue;
    if (match.start < cursor) continue;
    if (match.start > cursor) {
      segments.push({ type: "text", value: text.slice(cursor, match.start) });
    }
    segments.push({ type: "ref", id: match.id });
    cursor = match.end;
  }
  if (cursor < text.length) segments.push({ type: "text", value: text.slice(cursor) });
  return segments;
}
