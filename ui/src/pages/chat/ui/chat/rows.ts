import type { Message } from "@/shared/api";
import { effectiveTimeZone, zonedDayNumber } from "@/shared/lib/format";

// How long a silence may sit between two Messages before the stream opens a new
// time group. The reference groups a span of turns under one centred time; a
// lull is what makes the next span a new one. A Bot and the User answering each
// other in a burst stay under one group.
const TIME_GROUP_GAP_MS = 5 * 60 * 1000;

// One row of the Chat's stream. The Message keeps the identity the reads gave
// it, so a refresh that answers with the same record keeps the row — and the
// open app's frame inside it — mounted. An app Card's row outlives its Message
// for the moment the app needs to answer the host's teardown request: the Chat
// cannot remove the frame's DOM without killing the document, so the row stays
// in place, hidden, until the app answers or the bounded wait ends.
export interface ChatRow {
  message: Message;
  // Plain copies of what the row's bookkeeping needs. The effect phase must not
  // read a store proxy: a reactive read there is untracked and would never
  // update, and the Message object is the identity the row renders.
  id: string;
  // Whether the row holds an app: only that row has a document whose teardown
  // the Chat must let finish before the row leaves.
  app: boolean;
}

// One Message a snapshot lists, as the stream must show it.
export interface ChatRowSource {
  message: Message;
  id: string;
  app: boolean;
}

// The rows the stream renders for a snapshot of Messages, reusing the row — and
// with it the AppCard and the app's document — by Message id. The snapshot's
// order always wins: a live event may show a later Message before a read
// supplies an earlier one, and once the authoritative read arrives the earlier
// Message belongs above the later one, not after it. A row whose Message is gone
// but whose app has not answered the host's teardown request keeps its place in
// the stream (or waits after the snapshot's rows), because its frame must stay
// attached to answer.
export function orderRows(previous: ChatRow[], snapshot: ChatRowSource[]): ChatRow[] {
  const known = new Map(previous.map((row) => [row.id, row]));
  const listed = new Set(snapshot.map((entry) => entry.id));
  const rows = snapshot.map((entry) => {
    const row = known.get(entry.id);
    return row && row.message === entry.message && row.app === entry.app
      ? row
      : { message: entry.message, id: entry.id, app: entry.app };
  });
  const retired = previous.filter((row) => row.app && !listed.has(row.id));
  if (retired.length === 0) return rows;
  for (const row of retired) {
    const at = previous.indexOf(row);
    let anchor: string | null = null;
    for (let index = at + 1; index < previous.length; index += 1) {
      const candidate = previous[index];
      if (candidate && listed.has(candidate.id)) {
        anchor = candidate.id;
        break;
      }
    }
    const position = anchor === null ? -1 : rows.findIndex((entry) => entry.id === anchor);
    rows.splice(position === -1 ? rows.length : position, 0, row);
  }
  return rows;
}

// The day's first Message opens the day and its first group.
// Calendar days compare as whole numbers in the reader's zone: a DST day is
// still one day, and the locale never moves the boundary. An unreadable
// timestamp cannot name a day, so only two readable ones can share a day.
export function startsDay(
  before: Message,
  message: Message,
  tz: string = effectiveTimeZone(),
): boolean {
  const previous = zonedDayNumber(new Date(before.at), tz);
  const current = zonedDayNumber(new Date(message.at), tz);
  if (Number.isNaN(previous) || Number.isNaN(current)) {
    return Number.isNaN(previous) !== Number.isNaN(current);
  }
  return previous !== current;
}

// A time group opens a span of Messages under one centred time. A lull since
// the last Message opens another, so a long conversation reads as a few spans,
// not one endless run.
export function startsTimeGroup(
  before: Message,
  message: Message,
  tz: string = effectiveTimeZone(),
): boolean {
  if (startsDay(before, message, tz)) return true;
  const from = Date.parse(before.at);
  const to = Date.parse(message.at);
  if (!Number.isFinite(from) || !Number.isFinite(to)) return false;
  return to - from >= TIME_GROUP_GAP_MS;
}

// A run of turns by one author keeps one acting mark on the turn that starts
// it; the day's first turn starts a run too.
export function startsAuthorRun(
  before: Message,
  message: Message,
  tz: string = effectiveTimeZone(),
): boolean {
  return (
    before.author.kind !== message.author.kind ||
    before.author.id !== message.author.id ||
    startsDay(before, message, tz)
  );
}
