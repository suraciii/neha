import { type Locale, locale, t } from "@/shared/i18n";
import { parseScreenContextMessage } from "./screenContext";
import { effectiveTimeZone } from "./timeZone";

export function tokenCount(value: number, language: Locale = locale()): string {
  const count = value.toLocaleString(language);
  return t(value === 1 ? "usage.tokens.one" : "usage.tokens.other", { count }, language);
}

export function durationLabel(
  milliseconds: number | undefined,
  language: Locale = locale(),
): string {
  if (milliseconds === undefined) return "—";
  if (milliseconds < 1_000) {
    return t("runDetails.duration.ms", { count: milliseconds }, language);
  }
  const seconds = Math.round(milliseconds / 1_000);
  if (seconds < 60) return t("runDetails.duration.seconds", { seconds }, language);
  if (seconds < 3_600) {
    return t(
      "runDetails.duration.minutes",
      {
        minutes: Math.floor(seconds / 60),
        seconds: seconds % 60,
      },
      language,
    );
  }
  return t(
    "runDetails.duration.hours",
    {
      hours: Math.floor(seconds / 3_600),
      minutes: Math.floor((seconds % 3_600) / 60),
    },
    language,
  );
}

// One formatter per locale, zone, and shape: a page formats many timestamps,
// and building the formatter is the expensive part. A zone the engine refuses
// falls back to the reader's own clock instead of hiding the time.
const formatters = new Map<string, Intl.DateTimeFormat>();

function formatter(
  language: Locale | "en-GB",
  tz: string,
  kind: string,
  options: Intl.DateTimeFormatOptions,
): Intl.DateTimeFormat {
  const key = `${language}|${tz}|${kind}`;
  const cached = formatters.get(key);
  if (cached !== undefined) return cached;
  let created: Intl.DateTimeFormat;
  try {
    created = new Intl.DateTimeFormat(language, { ...options, timeZone: tz });
  } catch {
    created = new Intl.DateTimeFormat(language, options);
  }
  formatters.set(key, created);
  return created;
}

type DatePartType = Intl.DateTimeFormatPart["type"];

// The date and clock one zone shows for an instant, read through
// formatToParts so no `Date#getHours` (which silently means the host's zone)
// is involved.
function zonedFields(
  date: Date,
  tz: string,
): { year: number; month: number; day: number; hour: string; minute: string } {
  const parts = formatter("en-US", tz, "fields", {
    year: "numeric",
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
  }).formatToParts(date);
  const field = (type: DatePartType): string =>
    parts.find((part) => part.type === type)?.value ?? "";
  return {
    year: Number(field("year")),
    month: Number(field("month")),
    day: Number(field("day")),
    // Some engines still answer midnight as "24" on a 24-hour clock.
    hour: field("hour") === "24" ? "00" : field("hour"),
    minute: field("minute"),
  };
}

// The viewer's calendar day in the zone, as a whole number of days since the
// epoch. Comparing these numbers keeps a DST day (23 or 25 hours) from moving
// a day or week boundary.
//
// A page asks for the same Message timestamps on every refresh, so the answer
// is cached by zone and instant. The cache is bounded because a long-open page
// keeps seeing new "now" instants. A damaged Date is not a day: callers get
// NaN instead of an exception.
const dayNumbers = new Map<string, number>();
const DAY_NUMBER_CACHE_LIMIT = 4_096;

export function zonedDayNumber(date: Date, tz: string): number {
  const time = date.getTime();
  if (!Number.isFinite(time)) return Number.NaN;
  const key = `${tz}|${time}`;
  const cached = dayNumbers.get(key);
  if (cached !== undefined) return cached;
  const { year, month, day } = zonedFields(date, tz);
  const value = Math.floor(Date.UTC(year, month - 1, day) / 86_400_000);
  if (dayNumbers.size >= DAY_NUMBER_CACHE_LIMIT) {
    const oldest = dayNumbers.keys().next().value;
    if (oldest !== undefined) dayNumbers.delete(oldest);
  }
  dayNumbers.set(key, value);
  return value;
}

export function dateTimeLabel(
  value: string,
  language: Locale = locale(),
  tz: string = effectiveTimeZone(),
): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  if (language === "zh-CN") {
    const { year, month, day, hour, minute } = zonedFields(date, tz);
    return `${year} 年 ${month} 月 ${day} 日 ${hour}:${minute}`;
  }
  return formatter(language, tz, "dateTime", {
    dateStyle: "medium",
    timeStyle: "short",
    hourCycle: "h23",
  }).format(date);
}

export function timeOfDay(value: string, tz: string = effectiveTimeZone()): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  return formatter("en-GB", tz, "time", {
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
  }).format(date);
}

// A Date the formatter can read. `formatToParts` throws on an Invalid Date,
// while a damaged timestamp must simply not count as today.
function isValidDate(value: Date): boolean {
  return value instanceof Date && Number.isFinite(value.getTime());
}

export function isToday(
  date: Date,
  tz: string = effectiveTimeZone(),
  now: Date = new Date(),
): boolean {
  if (!isValidDate(date) || !isValidDate(now)) return false;
  return zonedDayNumber(date, tz) === zonedDayNumber(now, tz);
}

export function dayLabel(
  value: string,
  language: Locale = "en-US",
  tz: string = effectiveTimeZone(),
): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  const sameDay = isToday(date, tz);
  if (language === "zh-CN") {
    const { month, day } = zonedFields(date, tz);
    const dateText = `${month} 月 ${day} 日`;
    if (sameDay) return `${t("format.today", undefined, language)} · ${dateText}`;
    const weekday = formatter("zh-CN", tz, "weekday", { weekday: "short" }).format(date);
    return `${dateText} ${weekday}`;
  }
  const dateText = formatter("en-US", tz, "monthDay", {
    month: "short",
    day: "numeric",
  }).format(date);
  if (sameDay) return `${t("format.today", undefined, language)} · ${dateText}`;
  return formatter("en-US", tz, "weekdayMonthDay", {
    weekday: "short",
    month: "short",
    day: "numeric",
  }).format(date);
}

// Collapses a Message's Markdown source into one clean plain-text line for
// compact roster previews without mutating the recorded source text.
export function plainPreview(text: string): string {
  const parsed = parseScreenContextMessage(text);
  const source = parsed
    ? parsed.body !== ""
      ? parsed.body
      : parsed.contexts.map((ctx) => escapeControls(ctx.header)).join(" · ")
    : text;
  const cleaned = source
    // Only a fence that opens a line is a fence: a triple backtick inside a
    // paragraph is inline code, and clipping from it to the line's end would
    // drop the rest of the preview.
    .replace(/^[ \t]*```[^\n]*\n?/gm, " ")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(
      /^(?:[ \t]{0,3}(?:#{1,6}[ \t]+|>[ \t]?|[-*+][ \t]+(?:\[[ xX]\][ \t]+)?|\d+\.[ \t]+))+/gm,
      "",
    )
    // Emphasis may wrap across lines in the source; the preview folds the
    // lines into one, so its markers are stripped across them too. `*`, `**`,
    // and `~~` may open inside a word, as CommonMark allows; only a marker
    // followed by whitespace fails to open, and only one preceded by
    // whitespace fails to close. `_` and `__` stay intraword-excluded, so
    // `snake_case` and `foo__bar` keep their text. A lone marker (`*.md`,
    // `2**10`) has no pair and stays too.
    .replace(/\*\*\*(?=\S)([\s\S]*?\S)\*\*\*/g, "$1")
    .replace(/(?<![\p{L}\p{N}_])(___)(?=\S)([\s\S]*?\S)\1(?![\p{L}\p{N}_])/gu, "$2")
    .replace(/\*\*(?=\S)([\s\S]*?\S)\*\*/g, "$1")
    .replace(/(?<![\p{L}\p{N}_])(__)(?=\S)([\s\S]*?\S)\1(?![\p{L}\p{N}_])/gu, "$2")
    .replace(/\*(?=\S)([^*]*?\S)\*/g, "$1")
    .replace(/(?<![\p{L}\p{N}_])_(?=\S)([^_]*?\S)_(?![\p{L}\p{N}_])/gu, "$1")
    .replace(/~~(?=\S)([\s\S]*?\S)~~/g, "$1")
    .replace(/`{1,3}([^`]+?)`{1,3}/g, "$1")
    // A Message cut off mid-format still reads as text: drop a double or code
    // marker that opens at a word boundary and never closes. A single `*` is
    // left alone, because `*.md` is a file name rather than unfinished
    // emphasis.
    .replace(/(?<=^|[\s([{])(\*\*|__|~~)(?=\S)/gu, "")
    .replace(/(?<=^|[\s([{])`{1,3}(?=\S)/gu, "")
    .replace(/\s+/g, " ")
    .trim();
  return cleaned || source.trim();
}

// Everything but tab and newline: a carriage return or an escape sequence in
// an action is something the User should see, not a line break. The one
// implementation serves approval cards, activity rows, and their summaries.
const CONTROLS =
  // biome-ignore lint/suspicious/noControlCharactersInRegex: finding them is this expression's purpose.
  /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g;

// Shows control and bidi characters as escapes, so external text cannot
// mislead the eye about what the Bot is about to do. Tabs and newlines stay,
// since the surfaces showing it keep them.
export function escapeControls(text: string): string {
  return text.replace(CONTROLS, (char) => `\\u{${char.codePointAt(0)?.toString(16)}}`);
}

const COMPACT_UNITS = [
  { unit: "B", value: 1_000_000_000 },
  { unit: "M", value: 1_000_000 },
  { unit: "K", value: 1_000 },
] as const;

function compactDigits(scaled: number): number {
  return scaled < 10 ? 2 : scaled < 100 ? 1 : 0;
}

function compactScaled(scaled: number): string {
  const digits = compactDigits(scaled);
  const fixed = scaled.toFixed(digits);
  return digits === 0 ? fixed : fixed.replace(/\.?0+$/, "");
}

function compactNumber(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return "0";
  const whole = Math.round(value);
  if (whole < 1_000) return String(whole);
  let index = COMPACT_UNITS.findIndex((entry) => whole >= entry.value);
  if (index < 0) index = COMPACT_UNITS.length - 1;
  let scaled = whole / (COMPACT_UNITS[index]?.value ?? 1);
  const rounded = Number(scaled.toFixed(compactDigits(scaled)));
  // Three significant digits at the top of a unit (999.95K) carry into the
  // next unit instead of printing a four-digit mantissa.
  if (rounded >= 1_000 && index > 0) {
    index -= 1;
    scaled = whole / (COMPACT_UNITS[index]?.value ?? 1);
  }
  return `${compactScaled(scaled)}${COMPACT_UNITS[index]?.unit ?? ""}`;
}

/** Compact token counts with three significant digits: `940`, `1.25K`, `12.5K`, `278K`, `1M`, `5.27M`. */
export function compactTokens(value: number): string {
  return compactNumber(value);
}

/**
 * The share of input tokens served from the Provider's cache, as a percentage
 * with one decimal. A ratio below 100% never rounds up to a false 100%.
 */
export function cacheHitPercent(usage: {
  uncached_input: number;
  cache_read: number;
  cache_write?: number;
}): number | null {
  const uncached = Number.isFinite(usage.uncached_input) ? Math.max(0, usage.uncached_input) : 0;
  const cached = Number.isFinite(usage.cache_read) ? Math.max(0, usage.cache_read) : 0;
  const written = Number.isFinite(usage.cache_write) ? Math.max(0, usage.cache_write ?? 0) : 0;
  const total = uncached + cached + written;
  if (total <= 0) return null;
  if (cached >= total) return 100;
  const rounded = Math.round((cached / total) * 1000) / 10;
  return rounded >= 100 ? 99.9 : rounded;
}

/**
 * Compact byte sizes using 1024-byte binary steps, labelled with the
 * conventional KB / MB / GB units: `940 B`, `4.8 KB`, `42.3 KB`, `1 MB`.
 */
export function byteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB"] as const;
  let value = bytes;
  let index = 0;
  while (value >= 1_024 && index < units.length - 1) {
    value /= 1_024;
    index += 1;
  }
  if (index === 0) return `${Math.round(value)} B`;
  let rounded = Number(value.toFixed(1));
  // Rounding 1023.97 KB with one decimal reaches 1024 KB; carry to 1 MB.
  if (rounded >= 1_024 && index < units.length - 1) {
    value /= 1_024;
    index += 1;
    rounded = Number(value.toFixed(1));
  }
  return `${rounded.toFixed(1).replace(/\.0$/, "")} ${units[index]}`;
}

// A human-readable decimal SI size: 20 B, 1.5 KB, 100 MB, 1.5 GB.
export function formatBytes(size: number): string {
  if (size < 1000) return `${size} B`;
  const units = ["KB", "MB", "GB"];
  let value = size / 1000;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}
