// The reader's time zone: System follows the device, and a named IANA zone
// pins every displayed date. The choice belongs to the device, never to the
// Space record, and stays in this origin's storage so a browser keeps it
// across opens. The desktop shell is authoritative when it can answer: it
// remembers the choice across ports and updates, then hands it to every Space.
import { createSignal } from "solid-js";
import type { Locale } from "@/shared/i18n";

// Where the browser keeps the choice.
export const TIME_ZONE_STORAGE_KEY = "neha.time_zone";

// What the reader chose: System, or a validated IANA name.
export type TimeZonePreference = "system" | string;

// One row of the zone picker. The localized name and the offset are computed
// once per list so the view sorts and filters without touching Intl again.
export interface TimeZoneOption {
  id: string;
  // Empty when the generic name only repeats the offset (UTC, GMT, EST5EDT).
  localizedName: string;
  offsetLabel: string;
  offsetMinutes: number;
  // Lower-case haystack: the IANA id, its underscored words, the localized
  // name, the offset label, and the common utc+8 / gmt+8 / +08:00 spellings.
  searchText: string;
}

// Allows 0..2 slashes: UTC, GMT, CET, EST5EDT, Region/City, and
// Region/Subregion/City. The first character must be a letter, which rejects
// pure offsets such as "+08:00" (V8 accepts them, the Space's Rust side does
// not). SystemV/ is a legacy ICU prefix the Rust side also rejects.
const IANA_TIME_ZONE_PATTERN = /^[A-Za-z][A-Za-z0-9_+-]*(?:\/[A-Za-z0-9_+-]+){0,2}$/;
const MAX_TIME_ZONE_LENGTH = 64;

// Names V8's Intl.supportedValuesOf("timeZone") omits but the product keeps as
// modern, valid IANA ids.
const MODERN_IANA_ALIASES = ["UTC", "Asia/Kolkata", "Europe/Kyiv", "America/Ciudad_Juarez"];

// A restricted engine that lacks Intl.supportedValuesOf still offers the
// common zones rather than an empty picker.
const FALLBACK_TIME_ZONES: readonly string[] = [
  "UTC",
  "Africa/Cairo",
  "Africa/Johannesburg",
  "Africa/Lagos",
  "Africa/Nairobi",
  "America/Anchorage",
  "America/Argentina/Buenos_Aires",
  "America/Bogota",
  "America/Chicago",
  "America/Denver",
  "America/Halifax",
  "America/Los_Angeles",
  "America/Mexico_City",
  "America/New_York",
  "America/Phoenix",
  "America/Sao_Paulo",
  "America/St_Johns",
  "America/Toronto",
  "America/Vancouver",
  "Asia/Bangkok",
  "Asia/Dubai",
  "Asia/Hong_Kong",
  "Asia/Jakarta",
  "Asia/Jerusalem",
  "Asia/Kolkata",
  "Asia/Seoul",
  "Asia/Shanghai",
  "Asia/Singapore",
  "Asia/Taipei",
  "Asia/Tokyo",
  "Atlantic/Azores",
  "Australia/Adelaide",
  "Australia/Brisbane",
  "Australia/Eucla",
  "Australia/Melbourne",
  "Australia/Perth",
  "Australia/Sydney",
  "Europe/Amsterdam",
  "Europe/Athens",
  "Europe/Berlin",
  "Europe/Brussels",
  "Europe/Dublin",
  "Europe/Helsinki",
  "Europe/Istanbul",
  "Europe/Lisbon",
  "Europe/London",
  "Europe/Madrid",
  "Europe/Moscow",
  "Europe/Paris",
  "Europe/Prague",
  "Europe/Rome",
  "Europe/Stockholm",
  "Europe/Vienna",
  "Europe/Warsaw",
  "Europe/Zurich",
  "Pacific/Auckland",
  "Pacific/Chatham",
  "Pacific/Fiji",
  "Pacific/Honolulu",
  "Pacific/Marquesas",
  "Pacific/Midway",
];

let canonicalTimeZoneMap: Map<string, string> | null = null;

function getCanonicalTimeZoneMap(): Map<string, string> {
  if (canonicalTimeZoneMap !== null) return canonicalTimeZoneMap;
  const map = new Map<string, string>();
  for (const zone of [...supportedTimeZones(), ...MODERN_IANA_ALIASES]) {
    map.set(zone.toLowerCase(), zone);
  }
  canonicalTimeZoneMap = map;
  return map;
}

function supportedTimeZones(): string[] {
  try {
    const values =
      typeof Intl.supportedValuesOf === "function" ? Intl.supportedValuesOf("timeZone") : [];
    return values.length > 0 ? [...values] : [...FALLBACK_TIME_ZONES];
  } catch {
    return [...FALLBACK_TIME_ZONES];
  }
}

// A canonical IANA name, or null for anything the Space's Rust side would
// refuse. V8 accepts offsets and legacy forms the server does not, so this
// check is the client's half of one shared whitelist.
export function validTimeZone(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (
    trimmed.length === 0 ||
    trimmed.length > MAX_TIME_ZONE_LENGTH ||
    !IANA_TIME_ZONE_PATTERN.test(trimmed) ||
    /^SystemV\//i.test(trimmed)
  ) {
    return null;
  }
  let resolved: string;
  try {
    resolved = new Intl.DateTimeFormat("en-US", { timeZone: trimmed }).resolvedOptions().timeZone;
  } catch {
    return null;
  }
  const lower = trimmed.toLowerCase();
  if (lower === "utc" || lower === "etc/utc") return "UTC";
  const canonical = getCanonicalTimeZoneMap().get(lower);
  if (canonical !== undefined) return canonical;
  // A one-segment name or alias (est5edt, CET, GMT): keep its canonical case
  // only when Intl resolves the same spelling.
  if (typeof resolved === "string" && resolved.toLowerCase() === lower) return resolved;
  return trimmed;
}

// The device's zone right now. One Intl call: a test replaces it to stand in
// for a machine that cannot name a zone.
export function detectBrowserTimeZone(): string | null {
  try {
    return validTimeZone(new Intl.DateTimeFormat().resolvedOptions().timeZone);
  } catch {
    return null;
  }
}

function storedTimeZone(): TimeZonePreference {
  try {
    return validTimeZone(localStorage.getItem(TIME_ZONE_STORAGE_KEY)) ?? "system";
  } catch {
    return "system";
  }
}

function saveStoredTimeZone(value: string) {
  try {
    localStorage.setItem(TIME_ZONE_STORAGE_KEY, value);
  } catch {
    // A browser that blocks storage still switches for this page.
  }
}

function removeStoredTimeZone() {
  try {
    localStorage.removeItem(TIME_ZONE_STORAGE_KEY);
  } catch {
    // A browser that blocks storage has nothing to remove.
  }
}

// Two sources, deliberately separate:
// - the device's zone, read when the page opens and again when it returns to
//   the foreground, so a laptop that wakes in another zone catches up;
// - the desktop shell's zone, which is the only zone a Local Space may trust
//   when the browser cannot name one.
const [browserSystemTimeZone, setBrowserSystemTimeZone] = createSignal<string | null>(
  detectBrowserTimeZone(),
);
const [desktopSystemTimeZone, setDesktopSystemTimeZone] = createSignal<string | null>(null);
const [timeZonePreference, setTimeZonePreferenceSignal] = createSignal<TimeZonePreference>(
  storedTimeZone(),
);

const listeners = new Set<(next: string | null) => void>();

function emitEffectiveTimeZone(next: string | null) {
  for (const listener of [...listeners]) {
    try {
      listener(next);
    } catch {
      // One view's listener must not stop the others from following the change.
    }
  }
}

// The zone a connected Space is told, or null when the browser cannot name
// one. A pinned choice wins; otherwise the device is read live, so a zone that
// moved while the page slept is reported on the next connection.
export function effectiveSessionTimeZone(): string | null {
  const preference = timeZonePreference();
  if (preference !== "system") return preference;
  return detectBrowserTimeZone() ?? desktopSystemTimeZone();
}

// The zone every displayed date uses. Unlike the session value this is never
// null: a reader still sees dates when the device cannot name a zone.
export function effectiveTimeZone(): string {
  const preference = timeZonePreference();
  return preference !== "system" ? preference : systemTimeZone();
}

// The device's display zone. A browser that can name a zone wins; the desktop
// shell's zone covers a renderer that cannot; UTC keeps dates readable when
// neither answers. The session value stays separate because only a live device
// reading may be reported to a Space.
export function systemTimeZone(): string {
  return browserSystemTimeZone() ?? detectBrowserTimeZone() ?? desktopSystemTimeZone() ?? "UTC";
}

// A view that sends the session zone to a Space subscribes here rather than
// polling, so a pinned choice or a device that moved reaches it at once.
export function subscribeEffectiveTimeZone(listener: (next: string | null) => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export { timeZonePreference };

type DesktopTimeZoneBridge = {
  setTimeZone?: (timeZone: string | null) => Promise<unknown> | void;
};

function desktopBridge(): DesktopTimeZoneBridge | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as { nehaDesktop?: DesktopTimeZoneBridge }).nehaDesktop;
}

function syncDesktopTimeZone(value: string | null) {
  const bridge = desktopBridge();
  if (typeof bridge?.setTimeZone !== "function") return;
  try {
    const result = bridge.setTimeZone(value);
    if (result && typeof (result as Promise<unknown>).catch === "function") {
      void (result as Promise<unknown>).catch(() => {});
    }
  } catch {
    // A browser, or an older shell without the channel, keeps this page's
    // choice for as long as the origin lives.
  }
}

// Pins a zone, or returns to the device. An invalid value is ignored rather
// than saved, so a stale or mistyped choice can never reach the server.
export function setTimeZonePreference(next: TimeZonePreference): void {
  const normalized = next === "system" ? "system" : validTimeZone(next);
  if (normalized === null) return;
  const previous = effectiveSessionTimeZone();
  // A signal written in this same call is not visible to a reader until the
  // surrounding update flushes, so the session value is derived from the
  // argument and the values read before any write.
  const desktop = desktopSystemTimeZone();
  if (normalized === "system") removeStoredTimeZone();
  else saveStoredTimeZone(normalized);
  setTimeZonePreferenceSignal(normalized);
  syncDesktopTimeZone(normalized === "system" ? null : normalized);
  const current = normalized !== "system" ? normalized : (detectBrowserTimeZone() ?? desktop);
  if (current !== previous) emitEffectiveTimeZone(current);
}

// Applies the desktop's authoritative preference. This page never writes it
// back: the shell already saved it, and answering would race another window.
// The origin copy stays in step so the next opening and boot.js agree with the
// shell before this module runs.
export function applyDesktopTimeZone(saved: string | null, nextSystem?: string | null): void {
  const normalized = saved === null ? "system" : (validTimeZone(saved) ?? "system");
  const system = nextSystem === undefined ? undefined : validTimeZone(nextSystem);
  const previous = effectiveSessionTimeZone();
  const desktop = system === undefined ? desktopSystemTimeZone() : system;
  if (system !== undefined) setDesktopSystemTimeZone(system);
  if (normalized === "system") removeStoredTimeZone();
  else saveStoredTimeZone(normalized);
  setTimeZonePreferenceSignal(normalized);
  const current = normalized !== "system" ? normalized : (detectBrowserTimeZone() ?? desktop);
  if (current !== previous) emitEffectiveTimeZone(current);
}

// Re-reads the device's zone. The page calls this when the window regains
// focus or visibility: a laptop that woke in another zone must not keep
// sending the zone it left. A pinned choice still wins, but the subscription
// is told so a connected Space can compare with what it already sent.
export function refreshSystemTimeZone(): void {
  const next = detectBrowserTimeZone();
  if (next === browserSystemTimeZone()) return;
  setBrowserSystemTimeZone(next);
  emitEffectiveTimeZone(effectiveSessionTimeZone());
}

function offsetMinutesOf(timeZone: string, now: Date): number {
  try {
    const formatter = new Intl.DateTimeFormat("en-US", {
      timeZone,
      timeZoneName: "longOffset",
    });
    const part = formatter.formatToParts(now).find((value) => value.type === "timeZoneName");
    return parseOffsetPart(part?.value ?? "");
  } catch {
    return 0;
  }
}

// "GMT+05:30", "GMT-03:30", "GMT" and "UTC" are the shapes V8 produces.
function parseOffsetPart(value: string): number {
  const match = /^(?:GMT|UTC)(?:([+-])(\d{1,2})(?::(\d{2}))?)?$/.exec(value.trim());
  if (!match) return 0;
  const sign = match[1] === "-" ? -1 : 1;
  const hours = Number(match[2] ?? 0);
  const minutes = Number(match[3] ?? 0);
  return sign * (hours * 60 + minutes);
}

function offsetLabelOf(minutes: number): string {
  const sign = minutes < 0 ? "-" : "+";
  const absolute = Math.abs(minutes);
  const hours = String(Math.floor(absolute / 60)).padStart(2, "0");
  const rest = String(absolute % 60).padStart(2, "0");
  return `UTC${sign}${hours}:${rest}`;
}

// One zone's offset label on its own. A closed picker names the chosen or
// system zone on its trigger, and building the whole zone list for that one
// label would parse every zone the engine supports.
export function timeZoneOffsetLabel(timeZone: string, now: Date = new Date()): string | null {
  const valid = validTimeZone(timeZone);
  if (valid === null) return null;
  return offsetLabelOf(offsetMinutesOf(valid, now));
}

// The localized generic name, or "" when it only repeats the offset. UTC and
// GMT produce "GMT+00:00", and EST5EDT produces "GMT-05:00": showing that
// beside the offset label would say the same thing twice.
function localizedNameOf(timeZone: string, language: Locale, now: Date): string {
  try {
    const formatter = new Intl.DateTimeFormat(language, {
      timeZone,
      timeZoneName: "longGeneric",
    });
    const part = formatter.formatToParts(now).find((value) => value.type === "timeZoneName");
    const name = part?.value.trim() ?? "";
    return /^(?:GMT|UTC)/.test(name) ? "" : name;
  } catch {
    return "";
  }
}

function offsetSearchTerms(minutes: number): string[] {
  const sign = minutes < 0 ? "-" : "+";
  const absolute = Math.abs(minutes);
  const hours = Math.floor(absolute / 60);
  const rest = absolute % 60;
  const paddedHours = String(hours).padStart(2, "0");
  const paddedRest = String(rest).padStart(2, "0");
  const terms = [
    `${sign}${hours}`,
    `${sign}${paddedHours}`,
    `${sign}${paddedHours}:${paddedRest}`,
    `utc${sign}${hours}`,
    `utc${sign}${paddedHours}:${paddedRest}`,
    `gmt${sign}${hours}`,
    `gmt${sign}${paddedHours}:${paddedRest}`,
  ];
  if (minutes === 0) terms.push("utc", "gmt", "utc+0", "gmt+0");
  return terms;
}

function timeZoneCandidates(): string[] {
  const values = new Set<string>(["UTC", ...supportedTimeZones()]);
  const preference = timeZonePreference();
  if (preference !== "system") values.add(preference);
  values.add(systemTimeZone());
  const valid = new Set<string>();
  for (const value of values) {
    const zone = validTimeZone(value);
    if (zone !== null) valid.add(zone);
  }
  return [...valid];
}

function buildOption(timeZone: string, language: Locale, now: Date): TimeZoneOption {
  const offsetMinutes = offsetMinutesOf(timeZone, now);
  const localizedName = localizedNameOf(timeZone, language, now);
  const offsetLabel = offsetLabelOf(offsetMinutes);
  const searchText = [
    timeZone,
    timeZone.replace(/_/g, " "),
    localizedName,
    offsetLabel,
    ...offsetSearchTerms(offsetMinutes),
  ]
    .filter((term) => term !== "")
    .join(" ")
    .toLowerCase();
  return { id: timeZone, localizedName, offsetLabel, offsetMinutes, searchText };
}

function compareOptions(left: TimeZoneOption, right: TimeZoneOption): number {
  if (left.offsetMinutes !== right.offsetMinutes) return left.offsetMinutes - right.offsetMinutes;
  if (left.id === right.id) return 0;
  return left.id < right.id ? -1 : 1;
}

// Zone rows can be built only while the page shows the picker, so one build is
// reused briefly. The bucket bounds a stale offset after a DST transition and
// the key moves when the saved or system zone does.
const CACHE_BUCKET_MS = 15 * 60 * 1000;
let cached: { key: string; bucket: number; options: TimeZoneOption[] } | null = null;

// The zones the picker offers: UTC, every zone the engine supports, and any
// valid zone already saved or detected so an alias such as Asia/Kolkata stays
// visible. Sorted by UTC offset, then by IANA id.
export function listTimeZones(language: Locale): TimeZoneOption[] {
  const now = new Date();
  const key = `${language}|${timeZonePreference()}|${browserSystemTimeZone() ?? ""}|${
    desktopSystemTimeZone() ?? ""
  }`;
  const bucket = Math.floor(now.getTime() / CACHE_BUCKET_MS);
  if (cached !== null && cached.key === key && cached.bucket === bucket) {
    return [...cached.options];
  }
  const options = timeZoneCandidates()
    .map((timeZone) => buildOption(timeZone, language, now))
    .sort(compareOptions);
  cached = { key, bucket, options };
  return [...options];
}
