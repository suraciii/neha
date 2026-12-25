// Hydrates a page with the desktop shell's saved language and time zone.
//
// The shell owns the preference: it survives restarts, Local Space port
// changes, and application updates, none of which a Space's own origin
// storage survives. Every entry point asks for it before reading catalogs so
// the first paint is already in the reader's language, then listens for a
// change made in another window and re-reads both when the window comes back
// to the foreground. A browser, or an older shell with no getPreferences,
// simply keeps the origin storage and device detection.
import { applyDesktopLocale } from "@/shared/i18n";
import { applyDesktopTimeZone, refreshSystemTimeZone } from "@/shared/lib/format";
import { applyDesktopTheme } from "@/shared/lib/interaction";
import type { CompanionBridge } from "./companion";
import type { DesktopBridge, DesktopPreferences } from "./spaces";

type PreferencesBridge = Pick<DesktopBridge, "getPreferences" | "onPreferencesChanged">;

function preferencesBridge(): PreferencesBridge | null {
  if (typeof window === "undefined") return null;
  return (window.nehaDesktop ?? window.nehaCompanion ?? null) as
    | (DesktopBridge | CompanionBridge)
    | null;
}

// A shell that does not answer must never hold the first paint: this bound is
// the page's, not the shell's, and the page renders in its own language when
// the call is late or broken.
const GET_PREFERENCES_TIMEOUT_MS = 500;

let systemTimeZoneBound = false;
let preferencesSubscribed = false;
let preferencesRefreshInFlight = false;

// Re-reads the device's zone and the shell's preference when the page comes
// back: a laptop may have woken in another time zone, and the shell resolves
// a "follow the system" language from the computer, which the reader may have
// changed while the window was in the background. One read runs at a time, so
// a window that fires several focus events does not stack requests. A browser
// with no shell still refreshes the zone.
async function refreshVisiblePreferences(): Promise<void> {
  try {
    try {
      refreshSystemTimeZone();
    } catch {
      // A device that cannot answer keeps the zone the page already shows.
    }
    if (preferencesRefreshInFlight || typeof window === "undefined") return;
    const bridge = preferencesBridge();
    if (!bridge || typeof bridge.getPreferences !== "function") return;
    preferencesRefreshInFlight = true;
    try {
      applyPreferences(await readPreferences(bridge));
    } finally {
      preferencesRefreshInFlight = false;
    }
  } catch {
    // A refresh is best effort: the page already shows a language and zone.
  }
}

// The foreground listeners are bound once per window.
function bindSystemTimeZoneRefresh() {
  if (systemTimeZoneBound) return;
  if (typeof window === "undefined" || typeof document === "undefined") return;
  systemTimeZoneBound = true;
  window.addEventListener("focus", () => {
    void refreshVisiblePreferences();
  });
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") void refreshVisiblePreferences();
  });
}

function applyPreferences(preferences: DesktopPreferences | null) {
  if (!preferences || typeof preferences !== "object") return;
  const savedLocale =
    preferences.locale === "en-US" || preferences.locale === "zh-CN" ? preferences.locale : null;
  const systemLocale =
    preferences.systemLocale === "en-US" || preferences.systemLocale === "zh-CN"
      ? preferences.systemLocale
      : undefined;
  applyDesktopLocale(savedLocale, systemLocale);
  applyDesktopTimeZone(preferences.timeZone ?? null, preferences.systemTimeZone ?? null);
  if (
    preferences.theme === "system" ||
    preferences.theme === "light" ||
    preferences.theme === "dark"
  ) {
    applyDesktopTheme(preferences.theme);
  }
}

// One listener per window, however many entries asked to hydrate.
function subscribePreferencesChanged(bridge: PreferencesBridge) {
  if (preferencesSubscribed || typeof bridge.onPreferencesChanged !== "function") return;
  try {
    bridge.onPreferencesChanged((preferences) => applyPreferences(preferences));
    preferencesSubscribed = true;
  } catch {
    // A shell whose listener cannot be installed still answers getPreferences.
  }
}

// Resolves with the shell's answer, or null after the defensive timeout or a
// failed IPC call. It never rejects, so the caller's render path always runs.
function readPreferences(bridge: PreferencesBridge): Promise<DesktopPreferences | null> {
  const getPreferences = bridge.getPreferences;
  if (typeof getPreferences !== "function") return Promise.resolve(null);
  let request: Promise<DesktopPreferences | null>;
  try {
    request = Promise.resolve(getPreferences.call(bridge));
  } catch {
    return Promise.resolve(null);
  }
  return new Promise((resolve) => {
    let settled = false;
    let timer: number | undefined;
    const finish = (value: DesktopPreferences | null) => {
      if (settled) return;
      settled = true;
      window.clearTimeout(timer);
      resolve(value);
    };
    timer = window.setTimeout(() => finish(null), GET_PREFERENCES_TIMEOUT_MS);
    request.then(
      (value) => finish(value ?? null),
      () => finish(null),
    );
  });
}

// The one call every entry point makes before it reads catalogs. Resolves
// after the desktop's preference is applied, or after the shell stays silent
// past the timeout: the page renders either way.
export async function hydrateDesktopPreferences(): Promise<void> {
  bindSystemTimeZoneRefresh();
  if (typeof window === "undefined") return;
  const bridge = preferencesBridge();
  if (!bridge || typeof bridge.getPreferences !== "function") return;
  subscribePreferencesChanged(bridge);
  applyPreferences(await readPreferences(bridge));
}
