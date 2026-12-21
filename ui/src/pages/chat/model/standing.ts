// Standing Work is the Bot details panel's schedule and Watcher list. The Space
// owns the record; this module shapes its rows and applies the live events that
// change what the open panel shows.

import type {
  RecordEvent,
  StandingOutcome,
  StandingWorkFireView,
  StandingWorkUpdate,
  StandingWorkView,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { type Locale, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { effectiveTimeZone } from "@/shared/lib/format";

export interface StandingWorkState {
  supported: boolean;
  spacePaused: boolean;
  botId: string | null;
  rows: StandingWorkView[];
  loaded: boolean;
  loading: boolean;
  error: string | null;
  busy: string | null;
  history: Record<string, StandingWorkFireView[]>;
  historyLoading: Record<string, boolean>;
  historyErrors: Record<string, string | null>;
}

export function emptyStandingWork(): StandingWorkState {
  return {
    supported: true,
    spacePaused: false,
    botId: null,
    rows: [],
    loaded: false,
    loading: false,
    error: null,
    busy: null,
    history: {},
    historyLoading: {},
    historyErrors: {},
  };
}

export type StandingWorkEventKind = Extract<RecordEvent["kind"], `neha.standing_work.${string}`>;

export function isStandingWorkEvent(kind: string): kind is StandingWorkEventKind {
  return kind.startsWith("neha.standing_work.");
}

function updatedRow(
  row: StandingWorkView,
  update: StandingWorkUpdate,
  seq: string,
): StandingWorkView {
  return {
    ...row,
    ...(update.name !== undefined && update.name !== null ? { name: update.name } : {}),
    ...(update.trigger !== undefined && update.trigger !== null ? { trigger: update.trigger } : {}),
    ...(update.prompt !== undefined && update.prompt !== null ? { prompt: update.prompt } : {}),
    ...(update.paused !== undefined && update.paused !== null
      ? { paused: update.paused, next_due: update.paused ? null : row.next_due }
      : {}),
    seq,
  };
}

// Applies the visible part of one Standing Work event. A Firing does not carry
// the next due instant, so the runtime reads the authoritative list after it;
// the row still changes here at once and a one-time item can finish at once.
export function applyStandingWorkEvent(
  rows: StandingWorkView[],
  event: RecordEvent,
): StandingWorkView[] {
  if (
    event.kind !== "neha.standing_work.added" &&
    event.kind !== "neha.standing_work.updated" &&
    event.kind !== "neha.standing_work.removed" &&
    event.kind !== "neha.standing_work.fired" &&
    event.kind !== "neha.standing_work.fingerprint" &&
    event.kind !== "neha.standing_work.auto_paused" &&
    event.kind !== "neha.standing_work.stopped"
  ) {
    return rows;
  }
  const data = event.data;
  const work = data.work;
  if (event.kind === "neha.standing_work.added") {
    const data = event.data;
    if (rows.some((row) => row.work === work)) return rows;
    return [
      ...rows,
      {
        work,
        bot: data.bot,
        conversation: data.conversation,
        creator: data.creator,
        name: data.name,
        trigger: data.trigger,
        prompt: data.prompt,
        time_zone: data.time_zone,
        paused: false,
        done: false,
        next_due: null,
        failures: 0,
        seq: event.seq,
      },
    ];
  }
  if (event.kind === "neha.standing_work.removed") {
    return rows.filter((row) => row.work !== work);
  }
  if (event.kind === "neha.standing_work.updated") {
    return rows.map((row) => (row.work === work ? updatedRow(row, data, event.seq) : row));
  }
  if (event.kind === "neha.standing_work.auto_paused") {
    const failures = event.data.failures;
    return rows.map((row) =>
      row.work === work ? { ...row, paused: true, failures, next_due: null, seq: event.seq } : row,
    );
  }
  if (event.kind === "neha.standing_work.fired") {
    return rows.map((row) => {
      if (row.work !== work) return row;
      const once =
        row.trigger.kind === "schedule" && row.trigger.at !== undefined && row.trigger.at !== null;
      return once ? { ...row, done: true, next_due: null, seq: event.seq } : row;
    });
  }
  return rows;
}

// A Run now answer can finish before its event reaches this client. Keep the
// event's Firing in the open history immediately, then let the read refresh the
// Run's later status.
export function firingFromEvent(
  event: RecordEvent,
  outcome: StandingOutcome,
): StandingWorkFireView | null {
  if (event.kind !== "neha.standing_work.fired") return null;
  const data = event.data;
  return { scheduled_at: data.scheduled_at, fired_at: event.at, outcome };
}

// A compact status line for the surfaces that preview a Bot's Automations
// instead of managing them: how many are active, paused, failing, or done.
export function standingSummary(rows: readonly StandingWorkView[]): string {
  let active = 0;
  let paused = 0;
  let failed = 0;
  let done = 0;
  for (const work of rows) {
    if (work.done) done += 1;
    else if (work.paused) paused += 1;
    else if (work.failures > 0) failed += 1;
    else active += 1;
  }
  const parts: string[] = [];
  if (active > 0) parts.push(t("bot.standing.preview.active", { count: active }));
  if (paused > 0) parts.push(t("bot.standing.preview.paused", { count: paused }));
  if (failed > 0) parts.push(t("bot.standing.preview.failed", { count: failed }));
  if (done > 0) parts.push(t("bot.standing.preview.done", { count: done }));
  return parts.join(" · ");
}

export function standingFailure(reason: unknown): string {
  if (reason instanceof ProtocolError && reason.code === "forbidden") {
    return t("bot.standing.error.forbidden");
  }
  return messageFor(reason);
}

function everyInterval(seconds: number): string {
  if (seconds < 60) return t("bot.standing.trigger.everySeconds", { count: seconds });
  const minutes = seconds / 60;
  const hours = minutes / 60;
  const days = hours / 24;
  if (Number.isInteger(hours) && hours < 24) {
    return hours === 1
      ? t("bot.standing.trigger.everyHour")
      : t("bot.standing.trigger.everyHours", { count: hours });
  }
  if (Number.isInteger(days)) {
    return days === 1
      ? t("bot.standing.trigger.everyDay")
      : t("bot.standing.trigger.everyDays", { count: days });
  }
  return minutes === 1
    ? t("bot.standing.trigger.everyMinute")
    : t("bot.standing.trigger.everyMinutes", { count: minutes });
}

function zoned(
  value: string,
  timeZone: string,
  locale: Locale,
  options: Intl.DateTimeFormatOptions,
): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  try {
    return new Intl.DateTimeFormat(locale, { ...options, timeZone, hour12: false }).format(date);
  } catch {
    // A saved zone this engine no longer knows falls back to the reader's
    // display zone, and only then to the host's own clock, so a Standing Work
    // row always names a time.
    try {
      return new Intl.DateTimeFormat(locale, {
        ...options,
        timeZone: effectiveTimeZone(),
        hour12: false,
      }).format(date);
    } catch {
      return new Intl.DateTimeFormat(locale, { ...options, hour12: false }).format(date);
    }
  }
}

const WEEKDAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] as const;

function weekdayNames(days: readonly string[], locale: Locale): string[] {
  return days.map((day) => {
    const at = WEEKDAYS.indexOf(day as (typeof WEEKDAYS)[number]);
    const date = new Date(Date.UTC(2026, 0, 5 + Math.max(0, at)));
    return date.toLocaleDateString(locale, { weekday: "long", timeZone: "UTC" });
  });
}

function joinedNames(names: string[], locale: Locale): string {
  if (names.length < 2) return names[0] ?? "";
  const last = names.at(-1) ?? "";
  const rest = names.slice(0, -1).join(locale === "zh-CN" ? "、" : ", ");
  return `${rest} ${t("bot.standing.and")} ${last}`;
}

export function standingWhen(
  trigger: StandingWorkView["trigger"],
  timeZone: string,
  locale: Locale,
): string {
  if (trigger.kind === "watch") {
    return t("bot.standing.trigger.watch", {
      interval: everyInterval(trigger.every_seconds),
      command: trigger.command,
    });
  }
  if (trigger.at !== undefined && trigger.at !== null) {
    const at = zoned(trigger.at, timeZone, locale, {
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
    return t("bot.standing.trigger.once", { at });
  }
  if (trigger.every_seconds !== undefined && trigger.every_seconds !== null) {
    return everyInterval(trigger.every_seconds);
  }
  if (trigger.daily !== undefined && trigger.daily !== null) {
    return t("bot.standing.trigger.daily", { time: trigger.daily.time });
  }
  if (trigger.weekly !== undefined && trigger.weekly !== null) {
    const days = joinedNames(weekdayNames(trigger.weekly.weekdays, locale), locale);
    return t("bot.standing.trigger.weekly", { days, time: trigger.weekly.time });
  }
  if (trigger.monthly !== undefined && trigger.monthly !== null) {
    return t("bot.standing.trigger.monthly", {
      day: trigger.monthly.day,
      time: trigger.monthly.time,
    });
  }
  if (trigger.workdays !== undefined && trigger.workdays !== null) {
    if (trigger.workdays.calendar === "CN") {
      return t("bot.standing.trigger.workdays", { time: trigger.workdays.time }, locale);
    }
    return `${trigger.workdays.calendar} ${trigger.workdays.time}`;
  }
  return "";
}

function yearInZone(value: string, timeZone: string): number | null {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return null;
  try {
    return Number(new Intl.DateTimeFormat("en-US", { timeZone, year: "numeric" }).format(date));
  } catch {
    try {
      return Number(
        new Intl.DateTimeFormat("en-US", {
          timeZone: effectiveTimeZone(),
          year: "numeric",
        }).format(date),
      );
    } catch {
      return null;
    }
  }
}

// The gentle notice a workday schedule shows when its next due date falls in
// a year the active calendar does not know. The backend still schedules the
// day by the weekday fallback; the row says so plainly. The Space answers the
// question directly; an older Space's answer falls back to the built-in range.
export function standingWorkdayHint(
  trigger: StandingWorkView["trigger"],
  nextDue: string | null,
  timeZone: string,
  locale: Locale,
  workdayCalendarKnown?: StandingWorkView["workday_calendar_known"] | null,
): string | null {
  if (nextDue === null) return null;
  if (trigger.kind !== "schedule" || trigger.workdays === undefined || trigger.workdays === null) {
    return null;
  }
  if (trigger.workdays.calendar !== "CN") return null;
  if (workdayCalendarKnown === true) return null;
  if (workdayCalendarKnown === false) {
    return t("bot.standing.trigger.workdays.unknownYear", undefined, locale);
  }
  const year = yearInZone(nextDue, timeZone);
  if (year === null || (year >= 2025 && year <= 2027)) return null;
  return t("bot.standing.trigger.workdays.unknownYear", undefined, locale);
}

export function standingAbsolute(value: string, timeZone: string, locale: Locale): string {
  return zoned(value, timeZone, locale, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function standingRelative(value: string, now: number, locale: Locale): string {
  const at = Date.parse(value);
  if (!Number.isFinite(at)) return "";
  const seconds = Math.round((at - now) / 1000);
  const absolute = Math.abs(seconds);
  const formatter = new Intl.RelativeTimeFormat(locale, { numeric: "auto" });
  if (absolute < 60) return formatter.format(seconds, "second");
  if (absolute < 3_600) return formatter.format(Math.round(seconds / 60), "minute");
  if (absolute < 86_400) return formatter.format(Math.round(seconds / 3_600), "hour");
  return formatter.format(Math.round(seconds / 86_400), "day");
}

export function standingNext(
  value: string | null,
  timeZone: string,
  locale: Locale,
  now: number = Date.now(),
): string {
  if (value === null) return t("bot.standing.next.none");
  const relative = standingRelative(value, now, locale);
  const absolute = standingAbsolute(value, timeZone, locale);
  return t("bot.standing.next.value", { relative, absolute });
}
