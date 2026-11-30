// The reader's theme: System follows the device preference, and Light and Dark
// pin it. The choice belongs to this browser and never reaches the record.
//
// The theme applies before the first paint. `index.html` and `desktop.html`
// load `theme-boot.js` as a classic script in the head: it resolves the stored
// choice and names the theme on the document before any module runs. This
// module reads the named theme and keeps it current while the page lives. The
// two must agree: `theme.test.ts` runs the script's source against every
// choice and device preference.
import { createSignal } from "solid-js";

// What the reader chose, and what the client draws. A pinned choice draws that
// theme whatever the device prefers; System draws the device's preference.
export type ThemePreference = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";

// Where the browser keeps the choice: the same key the pre-paint script reads.
export const THEME_STORAGE_KEY = "neha.theme";

// The device's preference, as both the pre-paint script and this module ask it.
export const THEME_MEDIA_QUERY = "(prefers-color-scheme: dark)";

// The browser's address-bar colour for each theme: the ground the page paints
// (`--bg` in styles.css, one value per theme). The stylesheet test reads both
// sources and fails when they part.
export const LIGHT_THEME_COLOR = "#f8f7f5";
export const DARK_THEME_COLOR = "#0d0d0d";

// What a stored value means. Anything else is the default, System.
export function parseThemePreference(stored: string | null): ThemePreference {
  return stored === "light" || stored === "dark" ? stored : "system";
}

// What a choice draws on a device with the given preference.
export function resolveTheme(
  preference: ThemePreference,
  devicePrefersDark: boolean,
): ResolvedTheme {
  if (preference === "light") return "light";
  if (preference === "dark") return "dark";
  return devicePrefersDark ? "dark" : "light";
}

function mediaQuery(): MediaQueryList | null {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return null;
  return window.matchMedia(THEME_MEDIA_QUERY);
}

function devicePrefersDark(): boolean {
  return mediaQuery()?.matches ?? false;
}

function storedPreference(): ThemePreference {
  try {
    return parseThemePreference(localStorage.getItem(THEME_STORAGE_KEY));
  } catch {
    return "system";
  }
}

function savePreference(preference: ThemePreference) {
  try {
    localStorage.setItem(THEME_STORAGE_KEY, preference);
  } catch {
    // A browser that blocks storage still draws the chosen theme for this page.
  }
}

// What the client draws now. A Card app reads the same answer, so an app paints
// the theme the reader sees.
const [preference, setPreference] = createSignal<ThemePreference>(storedPreference());
const [systemDark, setSystemDark] = createSignal(devicePrefersDark());

export const themePreference = preference;

export function resolvedTheme(): ResolvedTheme {
  return resolveTheme(preference(), systemDark());
}

// Names the theme on the document root, which is what the stylesheet's dark
// tokens hang on, and moves the address-bar colour with it.
export function applyTheme(theme: ResolvedTheme) {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  root.dataset.theme = theme;
  const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (meta) meta.content = theme === "dark" ? DARK_THEME_COLOR : LIGHT_THEME_COLOR;
}

// The page opens on the theme the inline script named. A build that carries the
// script has already named it; a test or an unusual embedding resolves it here.
function openingTheme(): ResolvedTheme {
  if (typeof document !== "undefined") {
    const named = document.documentElement.dataset.theme;
    if (named === "light" || named === "dark") return named;
  }
  return resolvedTheme();
}

// The choice applies at once, everywhere on the page.
export function setTheme(next: ThemePreference) {
  setPreference(next);
  savePreference(next);
  applyTheme(resolveTheme(next, devicePrefersDark()));
}

// Follows a device preference change while System is chosen. A pinned choice
// ignores it. Returns the undo, so the page removes the listener when it ends.
export function watchSystemTheme(): () => void {
  const query = mediaQuery();
  if (!query) return () => {};
  const onChange = (event: MediaQueryListEvent) => {
    setSystemDark(event.matches);
    if (preference() === "system") applyTheme(event.matches ? "dark" : "light");
  };
  query.addEventListener("change", onChange);
  return () => query.removeEventListener("change", onChange);
}

applyTheme(openingTheme());
