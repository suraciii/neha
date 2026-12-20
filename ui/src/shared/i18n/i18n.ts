import { createSignal } from "solid-js";
import type { AppKey } from "./messages/en/app";
import type { BotGrantsKey } from "./messages/en/botGrants";
import type { ChatActionsKey } from "./messages/en/chatActions";
import type { ChatGrantsKey } from "./messages/en/chatGrants";
import type { ChatTargetKey } from "./messages/en/chatTarget";
import type { ConsoleKey } from "./messages/en/console";
import type { CoreKey } from "./messages/en/core";
import type { SettingsGrantsKey } from "./messages/en/settingsGrants";

export type Locale = "en-US" | "zh-CN";

// What the reader chose: a fixed language, or System to follow the device.
export type LocalePreference = "system" | Locale;

// Every supported interface language in its own native script so a User can
// always recognize their own language inside a dropdown regardless of which
// language is currently active.
export const SUPPORTED_LOCALES: readonly { value: Locale; nativeLabel: string }[] = [
  { value: "en-US", nativeLabel: "English" },
  { value: "zh-CN", nativeLabel: "简体中文" },
];
export type MessageKey =
  | CoreKey
  | AppKey
  | ConsoleKey
  | BotGrantsKey
  | ChatActionsKey
  | ChatGrantsKey
  | ChatTargetKey
  | SettingsGrantsKey;

// The client's copy is split by surface as well as by language. The shared
// catalog belongs to every entry point; the main Space and Console catalogs load
// only in the entries that render them. A page that renders a surface fetches
// its own language's chunk, so the desktop and Spaces pages never download the
// other language or the main client's copy.
export type CatalogDomain =
  | "core"
  | "app"
  | "console"
  | "botGrants"
  | "chatActions"
  | "chatGrants"
  | "chatTarget"
  | "settingsGrants";

type Catalog = Record<MessageKey, string>;
type CatalogModule = { default: Partial<Catalog> };

const loaders: Record<CatalogDomain, Record<Locale, () => Promise<CatalogModule>>> = {
  core: {
    "en-US": () => import("./messages/en/core"),
    "zh-CN": () => import("./messages/zh/core"),
  },
  app: {
    "en-US": () => import("./messages/en/app"),
    "zh-CN": () => import("./messages/zh/app"),
  },
  console: {
    "en-US": () => import("./messages/en/console"),
    "zh-CN": () => import("./messages/zh/console"),
  },
  botGrants: {
    "en-US": () => import("./messages/en/botGrants"),
    "zh-CN": () => import("./messages/zh/botGrants"),
  },
  chatActions: {
    "en-US": () => import("./messages/en/chatActions"),
    "zh-CN": () => import("./messages/zh/chatActions"),
  },
  chatTarget: {
    "en-US": () => import("./messages/en/chatTarget"),
    "zh-CN": () => import("./messages/zh/chatTarget"),
  },
  chatGrants: {
    "en-US": () => import("./messages/en/chatGrants"),
    "zh-CN": () => import("./messages/zh/chatGrants"),
  },
  settingsGrants: {
    "en-US": () => import("./messages/en/settingsGrants"),
    "zh-CN": () => import("./messages/zh/settingsGrants"),
  },
};

const dictionaries: Record<Locale, Partial<Catalog>> = { "en-US": {}, "zh-CN": {} };
const loaded: Record<Locale, Set<CatalogDomain>> = {
  "en-US": new Set(),
  "zh-CN": new Set(),
};

const STORAGE_KEY = "neha.locale";

function storedLocale(): Locale | null {
  try {
    const value = localStorage.getItem(STORAGE_KEY);
    return value === "en-US" || value === "zh-CN" ? value : null;
  } catch {
    return null;
  }
}

function matchSupportedLocale(value: string | null | undefined): Locale | null {
  if (typeof value !== "string") return null;
  const lower = value.trim().toLowerCase();
  if (lower === "zh" || lower.startsWith("zh-") || lower.startsWith("zh_")) return "zh-CN";
  if (lower === "en" || lower.startsWith("en-") || lower.startsWith("en_")) return "en-US";
  return null;
}

// The mainland and Chinese-region time zones whose readers expect Chinese on
// a first open, even when the OS or browser reports only a neutral locale tag
// such as `C`, `POSIX`, or an empty language list.
export const CHINESE_TIME_ZONES: readonly string[] = [
  "Asia/Shanghai",
  "Asia/Chongqing",
  "Asia/Harbin",
  "Asia/Urumqi",
  "Asia/Hong_Kong",
  "Asia/Macau",
  "Asia/Taipei",
];

const CHINESE_TIME_ZONE_SET = new Set(CHINESE_TIME_ZONES.map((zone) => zone.toLowerCase()));
const NEUTRAL_LANGUAGE_TAG = /^(?:c|posix)(?:[._].*)?$/;

function neutralLanguageTag(value: string | null | undefined): boolean {
  if (typeof value !== "string") return true;
  const lower = value.trim().toLowerCase();
  return lower === "" || NEUTRAL_LANGUAGE_TAG.test(lower);
}

function deviceTimeZone(): string | null {
  try {
    const zone = new Intl.DateTimeFormat().resolvedOptions().timeZone;
    return typeof zone === "string" ? zone : null;
  } catch {
    return null;
  }
}

function isChineseTimeZone(value: string | null): boolean {
  return value !== null && CHINESE_TIME_ZONE_SET.has(value.trim().toLowerCase());
}

// The device's own preference, in the order the browser lists it. A browser
// whose first language the client does not translate keeps looking rather than
// falling straight to English. A neutral or missing list still has no
// preference, so a Chinese-region time zone is the last language signal;
// an explicit `en-*` preference always stays English.
export function detectBrowserLocale(): Locale {
  const languages =
    typeof navigator === "undefined"
      ? []
      : Array.isArray(navigator.languages) && navigator.languages.length > 0
        ? navigator.languages
        : typeof navigator.language === "string"
          ? [navigator.language]
          : [];
  let neutral = true;
  for (const language of languages) {
    const matched = matchSupportedLocale(language);
    if (matched !== null) return matched;
    if (!neutralLanguageTag(language)) neutral = false;
  }
  return neutral && isChineseTimeZone(deviceTimeZone()) ? "zh-CN" : "en-US";
}

const stored = storedLocale();
const [systemLocale, setSystemLocale] = createSignal<Locale>(detectBrowserLocale());
const [localePreference, setLocalePreferenceSignal] = createSignal<LocalePreference>(
  stored ?? "system",
);
let activeLocale: Locale = stored ?? systemLocale();
const [locale, setLocaleSignal] = createSignal<Locale>(activeLocale);
// Moves when a language's chunk lands, so a view that rendered before the
// chunk arrived re-reads the copy it shows.
const [catalogVersion, setCatalogVersion] = createSignal(0);

// The shell's locale bridge, read structurally so this module never imports
// the desktop module (which reads this one back).
type DesktopLocaleBridge = {
  setLocale?: (locale: string | null, options?: { initial?: boolean }) => Promise<unknown> | void;
  getPreferences?: () => Promise<unknown> | unknown;
};

function desktopBridge(): DesktopLocaleBridge | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as { nehaDesktop?: DesktopLocaleBridge }).nehaDesktop;
}

function syncDesktopLocale(value: Locale | null, initial = false) {
  const bridge = desktopBridge();
  if (typeof bridge?.setLocale !== "function") return;
  try {
    const result = bridge.setLocale(value, initial ? { initial: true } : undefined);
    if (result && typeof (result as Promise<unknown>).catch === "function") {
      void (result as Promise<unknown>).catch(() => {});
    }
  } catch {
    // Browser environments or older shells without locale IPC keep working.
  }
}

function saveStoredLocale(value: Locale) {
  try {
    localStorage.setItem(STORAGE_KEY, value);
  } catch {
    // A browser that blocks storage still switches for this page.
  }
}

function removeStoredLocale() {
  try {
    localStorage.removeItem(STORAGE_KEY);
  } catch {
    // A browser that blocks storage has nothing to remove.
  }
}

function applyLanguage(value: Locale) {
  if (typeof document !== "undefined") {
    document.documentElement.lang = value;
  }
}

applyLanguage(locale());
{
  // An older shell can only be told the locale this page already stored, and
  // only before it learns to answer getPreferences. A shell that can read the
  // saved preference is the authority: pushing a stale per-origin value here
  // would overwrite the reader's choice on another Space.
  const bridge = desktopBridge();
  const initialStored = storedLocale();
  const legacyShell =
    typeof bridge?.setLocale === "function" && typeof bridge.getPreferences !== "function";
  if (initialStored && legacyShell) syncDesktopLocale(initialStored, true);
}

export { locale, localePreference, systemLocale };

// What the entry point renders. Remembering it lets a language switch load the
// same surfaces in the new language.
let usedDomains: CatalogDomain[] = [];

async function loadDomain(language: Locale, domain: CatalogDomain): Promise<void> {
  if (loaded[language].has(domain)) return;
  try {
    const module = await loaders[domain][language]();
    Object.assign(dictionaries[language], module.default);
    loaded[language].add(domain);
  } catch {
    // A chunk that cannot be fetched leaves the key it was asked for as the
    // fallback instead of blocking the entry; a later switch retries it.
  }
}

// Reads one language's copy for the surfaces an entry point renders, before it
// renders them. Every caller awaits this; a language chunk loads only once.
export async function useCatalogs(...domains: CatalogDomain[]): Promise<void> {
  usedDomains = domains;
  await Promise.all(domains.map((domain) => loadDomain(activeLocale, domain)));
  setCatalogVersion((version) => version + 1);
}

// Adds one more surface's copy after the entry chose its own catalogs, and
// keeps it on a language switch. The Space entry loads the Console this way
// only when a rolling upgrade hands it a Console page.
export async function useCatalog(domain: CatalogDomain): Promise<void> {
  if (!usedDomains.includes(domain)) usedDomains = [...usedDomains, domain];
  await loadDomain(activeLocale, domain);
  setCatalogVersion((version) => version + 1);
}

// Test-only full preload of both languages; the catalog split would otherwise
// make a test depend on which entry point it renders.
export async function loadAllCatalogs(language: Locale): Promise<void> {
  await Promise.all(
    (
      [
        "core",
        "app",
        "console",
        "botGrants",
        "chatActions",
        "chatGrants",
        "chatTarget",
        "settingsGrants",
      ] as const
    ).map((domain) => loadDomain(language, domain)),
  );
  setCatalogVersion((version) => version + 1);
}

function activateLocale(value: Locale) {
  activeLocale = value;
  setLocaleSignal(value);
  applyLanguage(value);
  const pending = usedDomains.filter((domain) => !loaded[value].has(domain));
  if (pending.length === 0) return;
  void Promise.all(pending.map((domain) => loadDomain(value, domain))).then(() => {
    setCatalogVersion((version) => version + 1);
  });
}

// Applies a locale forwarded by the desktop shell in a trusted page's URL
// without persisting it to localStorage or bouncing it back over IPC.
export function applyRequestedLocale(value: Locale) {
  activateLocale(value);
}

// The reader chose a language, or System to follow the device. The shell is
// told the choice so its menus, tray, and native dialogs move with the page.
export function setLocalePreference(value: LocalePreference): void {
  if (value === "system") {
    removeStoredLocale();
    setLocalePreferenceSignal("system");
    syncDesktopLocale(null);
    activateLocale(systemLocale());
    return;
  }
  saveStoredLocale(value);
  setLocalePreferenceSignal(value);
  syncDesktopLocale(value);
  activateLocale(value);
}

export function setLocale(value: Locale) {
  setLocalePreference(value);
}

// Applies the desktop's authoritative preference. This page only reads it:
// answering over IPC would race the shell and overwrite a choice made in
// another window. The local origin copy is kept in step so the next opening
// paints the same language before this module runs.
export function applyDesktopLocale(saved: Locale | null, nextSystemLocale?: Locale): void {
  // Read the new system value from the argument: a signal written in this same
  // call is not visible to a reader until the surrounding update flushes.
  const system = nextSystemLocale ?? systemLocale();
  if (nextSystemLocale !== undefined) setSystemLocale(nextSystemLocale);
  const fixed = saved === "en-US" || saved === "zh-CN" ? saved : null;
  setLocalePreferenceSignal(fixed ?? "system");
  if (fixed === null) removeStoredLocale();
  else saveStoredLocale(fixed);
  activateLocale(fixed ?? system);
}

export function toggleLocale() {
  setLocale(activeLocale === "en-US" ? "zh-CN" : "en-US");
}

function interpolate(template: string, params?: Record<string, string | number>): string {
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (match, name: string) =>
    name in params ? String(params[name]) : match,
  );
}

export function t(
  key: MessageKey,
  params?: Record<string, string | number>,
  language: Locale = locale(),
): string {
  // A chunk that lands after the first paint re-renders the views that call
  // this; reading the version inside their reactive scope is what does it.
  catalogVersion();
  const value =
    dictionaries[language][key] ?? dictionaries["en-US"][key] ?? dictionaries["zh-CN"][key];
  return value === undefined ? key : interpolate(value, params);
}

// The two catalogs as the language tests read them. A Production entry point
// fills only the domains and languages it renders.
export const catalogs = dictionaries as Record<Locale, Catalog>;
