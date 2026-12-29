import type { EntityRefKind } from "@/shared/api";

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

export interface EntityLinkTarget {
  kind: EntityRefKind;
  id: string;
}

export type EntityLinkTextSegment = { type: "text"; value: string } | { type: "ref"; id: string };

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
