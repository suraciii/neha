// What a Chat's Message read gives the view: the projection the roster
// shows, and the row identity a refresh must keep.

import type { Card, Handoff, Message, Preview } from "@/shared/api";
import { messageFiles, viewCardSummary } from "@/shared/lib/chat";
import { compareSeq, sameJson } from "@/shared/lib/primitives";
import { SKILL_SAVE_CARD_KIND } from "./skillSave";

export { unpackMessagePage } from "@/shared/api";
export { messageFiles } from "@/shared/lib/chat";

// Reads the handoff projection carried by a Bot Message. A malformed chain is
// ignored rather than rendered as a route the Space never recorded.
export function readHandoff(value: unknown): Handoff | null {
  if (typeof value !== "object" || value === null) return null;
  const data = value as Record<string, unknown>;
  if (
    typeof data.root !== "string" ||
    typeof data.command !== "string" ||
    typeof data.hop !== "number" ||
    !Number.isInteger(data.hop) ||
    data.hop < 1 ||
    data.hop > 4 ||
    !Array.isArray(data.path) ||
    data.path.length !== data.hop + 1 ||
    !data.path.every((bot) => typeof bot === "string")
  )
    return null;
  return { root: data.root, hop: data.hop, path: [...data.path], command: data.command };
}

// Reads the Automation attribution carried by a Message. A malformed value is
// ignored rather than shown as an Automation the record never named.
export function readAutomation(value: unknown): NonNullable<Message["automation"]> | null {
  if (typeof value !== "object" || value === null) return null;
  const data = value as Record<string, unknown>;
  if (typeof data.id !== "string" || typeof data.name !== "string") return null;
  return { id: data.id, name: data.name };
}

// Routing fields arrived with Group Messages. Older Chat records and fixtures
// omit them, so equality treats their absent form as the empty route rather
// than replacing an open app's frame on every refresh.
function sameMessage(left: Message, right: Message): boolean {
  return sameJson(
    {
      ...left,
      runs: left.runs ?? (left.run ? [left.run] : []),
      mentions: left.mentions ?? [],
      all_bots: left.all_bots ?? false,
      reply_to: left.reply_to ?? null,
      handoff: left.handoff ?? null,
    },
    {
      ...right,
      runs: right.runs ?? (right.run ? [right.run] : []),
      mentions: right.mentions ?? [],
      all_bots: right.all_bots ?? false,
      reply_to: right.reply_to ?? null,
      handoff: right.handoff ?? null,
    },
  );
}

// Keeps the row identity of every Message a read did not change. Solid's <For>
// keys rows by object identity, so a refresh that rebuilt equal Messages would
// remount each row — and an open app's frame would lose its state. Only a row
// whose content changed gets a new object.
export function preserveMessages(previous: Message[], next: Message[]): Message[] {
  if (previous.length === 0) return next;
  const known = new Map(previous.map((message) => [message.id, message]));
  return next.map((message) => {
    const old = known.get(message.id);
    return old && sameMessage(old, message) ? old : message;
  });
}

// Merges a refreshed latest page into the stream while retaining earlier loaded
// pages (when `hasMore` indicates older history exists beyond `latest` AND the
// refreshed window overlaps what is already loaded) and preserving object
// identity on unchanged rows. A disjoint refresh snaps cleanly to `latest` so
// no unreachable middle gap can form.
export function mergeRefreshedMessages(
  previous: Message[],
  latest: Message[],
  hasMore: boolean,
): Message[] {
  if (previous.length === 0) return latest;
  if (!hasMore) return preserveMessages(previous, latest);
  const firstLatest = latest[0];
  if (firstLatest === undefined) return [];
  const latestIds = new Set(latest.map((message) => message.id));
  if (!previous.some((message) => latestIds.has(message.id))) {
    return preserveMessages(previous, latest);
  }
  const earlier = previous.filter(
    (message) =>
      message.seq !== "optimistic" &&
      !latestIds.has(message.id) &&
      compareSeq(message.seq, firstLatest.seq) < 0,
  );
  return [...earlier, ...preserveMessages(previous, latest)];
}

// Merges an older page (or deep-linked target) into already-loaded messages in
// chronological `seq` order, deduplicating by ID while preserving existing
// object identity on unchanged rows and keeping optimistic drafts at the tail.
export function prependEarlierMessages(previous: Message[], earlier: Message[]): Message[] {
  if (earlier.length === 0) return previous;
  const known = new Set(previous.map((message) => message.id));
  const fresh = earlier.filter((message) => !known.has(message.id));
  if (fresh.length === 0) return previous;
  const optimistic = previous.filter((message) => message.seq === "optimistic");
  const committed = previous.filter((message) => message.seq !== "optimistic");
  const merged = [...fresh, ...committed].sort((left, right) => compareSeq(left.seq, right.seq));
  return optimistic.length === 0 ? merged : [...merged, ...optimistic];
}

// What the roster shows for one Message: a Chat's preview names the Message
// `previewableMessage` picks, while the composer previews its optimistic one.
export function previewOf(message: Message): Preview {
  const text = message.text.trim() === "" ? viewCardSummary(message.card) : message.text;
  return {
    text,
    file: messageFiles(message).length > 0,
    card: message.card != null,
    at: message.at,
  };
}

// A `skill_save` Card records a Skill's save state, not a Message's content.
// The record skips it when it builds a Chat's preview, so the live stream and
// a refresh skip it too and keep the last real Message on the roster.
export function previewableCard(card: Card | null | undefined): boolean {
  return card?.kind !== SKILL_SAVE_CARD_KIND;
}

// The Message whose preview a Chat shows: the last one the roster may name, or
// null when every Message in the list is a `skill_save` Card.
export function previewableMessage(messages: readonly Message[]): Message | null {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (message !== undefined && previewableCard(message.card)) return message;
  }
  return null;
}
