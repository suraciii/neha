import type { AppContextEntry } from "@/shared/api";

// The interactive apps' latest state, per Conversation and Card. A Card's app
// hands the host `ui/update-model-context`; the host keeps the newest text and
// sends it with the next Message. Nothing here becomes a Chat bubble, triggers
// a Run, or is shown to the reader.

// The bounds the Space accepts for one Message's app context.
export const MAX_APP_CONTEXT_ENTRIES = 4;
export const MAX_APP_CONTEXT_ENTRY_BYTES = 4 * 1024;
export const MAX_APP_CONTEXT_BYTES = 16 * 1024;

// Scope key for app model context: a 1:1 Chat shares one scope, while every
// Thread in a Group has its own scope so sibling Threads and new top-level
// Group Threads never share app state.
export function appContextKey(chatId: string, threadId?: string | null): string {
  return threadId ? `${chatId}:${threadId}` : chatId;
}

interface StoredAppContext {
  text: string;
  owner?: symbol;
}

// The context of each Conversation, keyed by the Card's Message. Insertion
// order is the order the apps last spoke, so the newest entries win the room.
const contexts = new Map<string, Map<string, StoredAppContext>>();

// White_Space as Rust's `str::trim` reads it. JavaScript's `trim` leaves
// U+0085 in place, so a text of only NEXT LINE would pass the client and fail
// the Space's empty check on every later send.
function isRustWhitespace(code: number): boolean {
  return (
    (code >= 0x09 && code <= 0x0d) ||
    code === 0x20 ||
    code === 0x85 ||
    code === 0xa0 ||
    code === 0x1680 ||
    (code >= 0x2000 && code <= 0x200a) ||
    code === 0x2028 ||
    code === 0x2029 ||
    code === 0x202f ||
    code === 0x205f ||
    code === 0x3000
  );
}

// Replaces a lone UTF-16 surrogate with U+FFFD. A lone surrogate has no
// UTF-8 spelling; JSON would escape it in a form the Space cannot decode.
export function wellFormedText(text: string): string {
  let out = "";
  for (let index = 0; index < text.length; index += 1) {
    const code = text.charCodeAt(index);
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = index + 1 < text.length ? text.charCodeAt(index + 1) : 0;
      if (next >= 0xdc00 && next <= 0xdfff) {
        out += text.slice(index, index + 2);
        index += 1;
      } else {
        out += "\uFFFD";
      }
    } else if (code >= 0xdc00 && code <= 0xdfff) {
      out += "\uFFFD";
    } else {
      out += text[index];
    }
  }
  return out;
}

// Normalizes app text to well-formed Unicode, strips NUL, and trims the
// whitespace the Space trims. The result is what may be cached and sent.
export function normalizeAppContextText(text: string): string {
  const wellFormed = wellFormedText(text.replaceAll("\u0000", ""));
  let start = 0;
  let end = wellFormed.length;
  while (start < end && isRustWhitespace(wellFormed.charCodeAt(start))) start += 1;
  while (end > start && isRustWhitespace(wellFormed.charCodeAt(end - 1))) end -= 1;
  return wellFormed.slice(start, end);
}

// Returns structured data with every string well-formed, so JSON.stringify
// cannot emit an unpaired surrogate escape.
export function sanitizeAppContextJson(value: unknown): unknown {
  if (typeof value === "string") return wellFormedText(value.replaceAll("\u0000", ""));
  if (Array.isArray(value)) return value.map(sanitizeAppContextJson);
  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.entries(value as Record<string, unknown>).map(([key, entry]) => [
        wellFormedText(key),
        sanitizeAppContextJson(entry),
      ]),
    );
  }
  return value;
}

// The bytes a string takes on the wire, which is what the Space bounds.
function byteLength(text: string): number {
  return new TextEncoder().encode(text).byteLength;
}

// Cuts a string to a UTF-8 byte bound without splitting a character.
export function boundedAppContext(text: string, limit = MAX_APP_CONTEXT_ENTRY_BYTES): string {
  const normalized = normalizeAppContextText(text);
  if (byteLength(normalized) <= limit) return normalized;
  const characters = Array.from(normalized);
  let low = 0;
  let high = characters.length;
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    if (byteLength(characters.slice(0, middle).join("")) <= limit) low = middle;
    else high = middle - 1;
  }
  return characters.slice(0, low).join("");
}

// Keeps one app's latest text for a Conversation and Card. A later update from
// the same Card replaces the earlier one. Passing `owner` lets a mounted
// instance clear only the state it wrote when a Message is shown in two panes
// at once (such as a Group root in both Stream and ThreadView).
export function setAppContext(
  conversation: string,
  message: string,
  text: string,
  owner?: symbol,
): void {
  const trimmed = normalizeAppContextText(text);
  if (trimmed === "") return;
  const bounded = boundedAppContext(trimmed);
  if (bounded === "") return;
  let cards = contexts.get(conversation);
  if (!cards) {
    cards = new Map();
    contexts.set(conversation, cards);
  }
  // Re-inserting moves the Card to the newest position.
  cards.delete(message);
  cards.set(message, { text: bounded, owner });
  while (cards.size > MAX_APP_CONTEXT_ENTRIES) {
    const oldest = cards.keys().next();
    if (oldest.done) break;
    cards.delete(oldest.value);
  }
}

// Drops one Card's state: the Card unmounted, or its app navigated away. When
// `owner` is given, only state written by that same instance is dropped.
export function clearAppContext(conversation: string, message: string, owner?: symbol): void {
  const cards = contexts.get(conversation);
  if (!cards) return;
  const current = cards.get(message);
  if (!current) return;
  if (owner !== undefined && current.owner !== owner) return;
  cards.delete(message);
  if (cards.size === 0) contexts.delete(conversation);
}

// The entries a send in this Conversation carries. The newest Card's state
// keeps its room first, so the total stays inside the Space's bound.
export function appContextFor(conversation: string): AppContextEntry[] {
  const cards = contexts.get(conversation);
  if (!cards) return [];
  const entries = Array.from(cards, ([message, entry]) => ({ message, text: entry.text }));
  const kept: AppContextEntry[] = [];
  let total = 0;
  for (let index = entries.length - 1; index >= 0; index -= 1) {
    const entry = entries[index];
    if (!entry) continue;
    const size = byteLength(entry.text);
    if (total + size > MAX_APP_CONTEXT_BYTES) continue;
    kept.unshift(entry);
    total += size;
  }
  return kept;
}

// Clears every Conversation's state. Tests use it between views; a page never
// calls it while Cards are mounted.
export function resetAppContexts(): void {
  contexts.clear();
}
