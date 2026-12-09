import { type Locale, locale, t } from "@/shared/i18n";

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

export function dateTimeLabel(value: string, language: Locale = locale()): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  if (language === "zh-CN") {
    const time = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
    return `${date.getFullYear()} 年 ${date.getMonth() + 1} 月 ${date.getDate()} 日 ${time}`;
  }
  return new Intl.DateTimeFormat(language, {
    dateStyle: "medium",
    timeStyle: "short",
    hourCycle: "h23",
  }).format(date);
}

export function timeOfDay(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit", hour12: false });
}

export function dayLabel(value: string, language: Locale = "en-US"): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  const today = new Date();
  const sameDay =
    date.getFullYear() === today.getFullYear() &&
    date.getMonth() === today.getMonth() &&
    date.getDate() === today.getDate();
  if (language === "zh-CN") {
    const dateText = `${date.getMonth() + 1} 月 ${date.getDate()} 日`;
    if (sameDay) return `${t("format.today", undefined, language)} · ${dateText}`;
    const weekday = date.toLocaleDateString("zh-CN", { weekday: "short" });
    return `${dateText} ${weekday}`;
  }
  const dateText = date.toLocaleDateString("en-US", { month: "short", day: "numeric" });
  if (sameDay) return `${t("format.today", undefined, language)} · ${dateText}`;
  return date.toLocaleDateString("en-US", { weekday: "short", month: "short", day: "numeric" });
}

export function firstName(name: string): string {
  return name.trim().split(/\s+/)[0] ?? name;
}

// Collapses a Message's Markdown source into one clean plain-text line for
// compact roster previews without mutating the recorded source text.
export function plainPreview(text: string): string {
  const cleaned = text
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
    .replace(/(\*\*\*|___|\*\*|__|~~)(.*?)\1/g, "$2")
    .replace(/`{1,3}([^`\n]+)`{1,3}/g, "$1")
    .replace(/\s+/g, " ")
    .trim();
  return cleaned || text.trim();
}
