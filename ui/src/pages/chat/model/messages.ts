// What a Chat's Message read gives the view: the projection the roster
// shows, and the row identity a refresh must keep.

import type { Handoff, Message, Preview } from "@/shared/api";

import { sameJson } from "@/shared/lib/same-json";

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

// What the roster shows for a Chat's last Message.
export function previewOf(message: Message): Preview {
  return {
    text: message.text,
    file: message.file !== null,
    card: message.card != null,
    at: message.at,
  };
}
