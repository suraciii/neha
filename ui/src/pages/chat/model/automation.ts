// Automation is the Bot details panel's schedule and Watcher list. The Space
// owns the record; this module shapes its rows and applies the live events that
// change what the open panel shows.

import type {
  AutomationFireView,
  AutomationOutcome,
  AutomationUpdate,
  AutomationView,
  RecordEvent,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { type Locale, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";

export interface AutomationState {
  supported: boolean;
  spacePaused: boolean;
  botId: string | null;
  rows: AutomationView[];
  loaded: boolean;
  loading: boolean;
  error: string | null;
  busy: string | null;
  history: Record<string, AutomationFireView[]>;
  historyLoading: Record<string, boolean>;
  historyErrors: Record<string, string | null>;
}

export function emptyAutomation(): AutomationState {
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

export function isAutomationEvent(kind: string): boolean {
  return kind.startsWith("neha.automation.");
}

function updatedRow(row: AutomationView, update: AutomationUpdate, seq: string): AutomationView {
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

// Applies the visible part of one Automation event. A Firing does not carry
// the next due instant, so the runtime reads the authoritative list after it;
// the row still changes here at once and a one-time item can finish at once.
export function applyAutomationEvent(rows: AutomationView[], event: RecordEvent): AutomationView[] {
  const data = event.data ?? {};
  const work = typeof data.work === "string" ? data.work : null;
  if (work === null) return rows;
  if (event.kind === "neha.automation.added") {
    if (rows.some((row) => row.work === work)) return rows;
    if (
      typeof data.bot !== "string" ||
      typeof data.conversation !== "string" ||
      typeof data.creator !== "string" ||
      typeof data.name !== "string" ||
      typeof data.prompt !== "string" ||
      typeof data.time_zone !== "string" ||
      typeof data.trigger !== "object" ||
      data.trigger === null
    ) {
      return rows;
    }
    return [
      ...rows,
      {
        work,
        bot: data.bot,
        conversation: data.conversation,
        creator: data.creator,
        name: data.name,
        trigger: data.trigger as AutomationView["trigger"],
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
  if (event.kind === "neha.automation.removed") {
    return rows.filter((row) => row.work !== work);
  }
  if (event.kind === "neha.automation.updated") {
    const update = data as AutomationUpdate;
    return rows.map((row) => (row.work === work ? updatedRow(row, update, event.seq) : row));
  }
  if (event.kind === "neha.automation.auto_paused") {
    const failures = typeof data.failures === "number" ? data.failures : 0;
    return rows.map((row) =>
      row.work === work ? { ...row, paused: true, failures, next_due: null, seq: event.seq } : row,
    );
  }
  if (event.kind === "neha.automation.fired") {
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
  outcome: AutomationOutcome,
): AutomationFireView | null {
  const data = event.data ?? {};
  if (
    event.kind !== "neha.automation.fired" ||
    typeof data.work !== "string" ||
    typeof data.scheduled_at !== "string"
  ) {
    return null;
  }
  return { scheduled_at: data.scheduled_at, fired_at: event.at, outcome };
}

export function automationFailure(reason: unknown): string {
  if (reason instanceof ProtocolError && reason.code === "forbidden") {
    return t("bot.automation.error.forbidden");
  }
  return messageFor(reason);
}

function everyInterval(seconds: number): string {
  if (seconds < 60) return t("bot.automation.trigger.everySeconds", { count: seconds });
  const minutes = seconds / 60;
  const hours = minutes / 60;
  const days = hours / 24;
  if (Number.isInteger(hours) && hours < 24) {
    return hours === 1
      ? t("bot.automation.trigger.everyHour")
      : t("bot.automation.trigger.everyHours", { count: hours });
  }
  if (Number.isInteger(days)) {
    return days === 1
      ? t("bot.automation.trigger.everyDay")
      : t("bot.automation.trigger.everyDays", { count: days });
  }
  return minutes === 1
    ? t("bot.automation.trigger.everyMinute")
    : t("bot.automation.trigger.everyMinutes", { count: minutes });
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
    return new Intl.DateTimeFormat(locale, { ...options, hour12: false }).format(date);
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
  return `${rest} ${t("bot.automation.and")} ${last}`;
}

export function automationWhen(
  trigger: AutomationView["trigger"],
  timeZone: string,
  locale: Locale,
): string {
  if (trigger.kind === "watch") {
    return t("bot.automation.trigger.watch", {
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
    return t("bot.automation.trigger.once", { at });
  }
  if (trigger.every_seconds !== undefined && trigger.every_seconds !== null) {
    return everyInterval(trigger.every_seconds);
  }
  if (trigger.daily !== undefined && trigger.daily !== null) {
    return t("bot.automation.trigger.daily", { time: trigger.daily.time });
  }
  if (trigger.weekly !== undefined && trigger.weekly !== null) {
    const days = joinedNames(weekdayNames(trigger.weekly.weekdays, locale), locale);
    return t("bot.automation.trigger.weekly", { days, time: trigger.weekly.time });
  }
  if (trigger.monthly !== undefined && trigger.monthly !== null) {
    return t("bot.automation.trigger.monthly", {
      day: trigger.monthly.day,
      time: trigger.monthly.time,
    });
  }
  return "";
}

export function automationAbsolute(value: string, timeZone: string, locale: Locale): string {
  return zoned(value, timeZone, locale, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function automationRelative(value: string, now: number, locale: Locale): string {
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

export function automationNext(
  value: string | null,
  timeZone: string,
  locale: Locale,
  now: number = Date.now(),
): string {
  if (value === null) return t("bot.automation.next.none");
  const relative = automationRelative(value, now, locale);
  const absolute = automationAbsolute(value, timeZone, locale);
  return t("bot.automation.next.value", { relative, absolute });
}
