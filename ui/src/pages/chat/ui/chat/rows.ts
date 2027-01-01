import type { Message } from "@/shared/api";
import { type Locale, locale, t } from "@/shared/i18n";
import { effectiveTimeZone, timeOfDay, zonedDayNumber } from "@/shared/lib/format";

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
// still one day, and the locale never moves the boundary. Two unreadable
// timestamps share the same empty label (both day numbers are NaN).
export function startsDay(
  before: Message,
  message: Message,
  tz: string = effectiveTimeZone(),
): boolean {
  const previous = zonedDayNumber(new Date(before.at), tz);
  const current = zonedDayNumber(new Date(message.at), tz);
  return !Object.is(previous, current);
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

// A one-to-one Chat's silent divider. A day opens with its date and time
// (`Today  14:22`, `Yesterday  18:06`, `Dec 27  09:10`, or the year when it is
// not the reader's current year); a same-day lull after at least five minutes
// opens with only its `HH:mm`.
export interface DmTimeDivider {
  kind: "day" | "time";
  date: string | null;
  time: string;
}

const dateParts = new Map<
  string,
  { year: number; month: number; day: number; monthShort: string }
>();

function readerDateParts(
  date: Date,
  tz: string,
): { year: number; month: number; day: number; monthShort: string } {
  const key = `${tz}|${date.getTime()}`;
  const cached = dateParts.get(key);
  if (cached !== undefined) return cached;
  let parts: Intl.DateTimeFormatPart[] = [];
  try {
    parts = new Intl.DateTimeFormat("en-US", {
      timeZone: tz,
      year: "numeric",
      month: "numeric",
      day: "numeric",
    }).formatToParts(date);
  } catch {
    parts = new Intl.DateTimeFormat("en-US", {
      year: "numeric",
      month: "numeric",
      day: "numeric",
    }).formatToParts(date);
  }
  const pick = (type: Intl.DateTimeFormatPartTypes): string =>
    parts.find((part) => part.type === type)?.value ?? "";
  let monthShort = "";
  try {
    monthShort = new Intl.DateTimeFormat("en-US", {
      timeZone: tz,
      month: "short",
    }).format(date);
  } catch {
    monthShort = new Intl.DateTimeFormat("en-US", { month: "short" }).format(date);
  }
  const value = {
    year: Number(pick("year")),
    month: Number(pick("month")),
    day: Number(pick("day")),
    monthShort,
  };
  if (dateParts.size >= 4_096) {
    const oldest = dateParts.keys().next().value;
    if (oldest !== undefined) dateParts.delete(oldest);
  }
  dateParts.set(key, value);
  return value;
}

/** The visible date for a one-to-one day divider (Today/Yesterday/month-day/year). */
export function dmDayLabel(
  value: string,
  language: Locale = locale(),
  tz: string = effectiveTimeZone(),
  now: Date = new Date(),
): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  const dayNumber = zonedDayNumber(date, tz);
  const nowNumber = zonedDayNumber(now, tz);
  if (Object.is(dayNumber, nowNumber)) return t("chat.date.today", undefined, language);
  if (Number.isFinite(dayNumber) && Number.isFinite(nowNumber) && dayNumber === nowNumber - 1) {
    return t("chat.date.yesterday", undefined, language);
  }
  const current = readerDateParts(date, tz);
  const today = readerDateParts(now, tz);
  if (language === "zh-CN") {
    return current.year === today.year
      ? `${current.month} 月 ${current.day} 日`
      : `${current.year} 年 ${current.month} 月 ${current.day} 日`;
  }
  return current.year === today.year
    ? `${current.monthShort} ${current.day}`
    : `${current.monthShort} ${current.day}, ${current.year}`;
}

/** The one-to-one divider a Message opens, or null when it starts no group. */
export function dmTimeDivider(
  before: Message | undefined,
  message: Message,
  language: Locale = locale(),
  tz: string = effectiveTimeZone(),
  now: Date = new Date(),
): DmTimeDivider | null {
  if (before === undefined) {
    return {
      kind: "day",
      date: dmDayLabel(message.at, language, tz, now),
      time: timeOfDay(message.at, tz),
    };
  }
  if (startsDay(before, message, tz)) {
    return {
      kind: "day",
      date: dmDayLabel(message.at, language, tz, now),
      time: timeOfDay(message.at, tz),
    };
  }
  if (startsTimeGroup(before, message, tz)) {
    return { kind: "time", date: null, time: timeOfDay(message.at, tz) };
  }
  return null;
}
