import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { stubDesktopBridge, stubMatchMedia } from "@/test/browserEnv";
import {
  applyDesktopTheme,
  DARK_THEME_COLOR,
  LIGHT_THEME_COLOR,
  parseThemePreference,
  resolvedTheme,
  resolveTheme,
  setTheme,
  THEME_MEDIA_QUERY,
  THEME_STORAGE_KEY,
  themePreference,
  watchSystemTheme,
} from "./theme";

// The client's theme choice: what it means, what it draws, where it stays, and
// how it follows the device while System is chosen. The pre-paint script and
// the palette live in `src/theme.test.ts`.

function themeMeta(): HTMLMetaElement | null {
  return document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
}

// The Space's page carries the address-bar colour; a test document does not.
function ensureThemeMeta() {
  if (themeMeta()) return;
  const meta = document.createElement("meta");
  meta.name = "theme-color";
  document.head.append(meta);
}

beforeEach(ensureThemeMeta);

afterEach(() => {
  flush(() => setTheme("system"));
  localStorage.removeItem(THEME_STORAGE_KEY);
  localStorage.removeItem(`${THEME_STORAGE_KEY}Choice`);
});

describe("the theme choice", () => {
  it("means System unless the browser stored Light or Dark", () => {
    expect(parseThemePreference(null)).toBe("system");
    expect(parseThemePreference("system")).toBe("system");
    expect(parseThemePreference("light")).toBe("light");
    expect(parseThemePreference("dark")).toBe("dark");
    // A value from a future build or a curious reader is the default, never an
    // error.
    expect(parseThemePreference("blue")).toBe("system");
    expect(parseThemePreference("")).toBe("system");
  });

  it("resolves System from the device and pins Light and Dark", () => {
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("system", false)).toBe("light");
    // A pinned choice draws its own theme whatever the device prefers.
    expect(resolveTheme("dark", false)).toBe("dark");
    expect(resolveTheme("light", true)).toBe("light");
  });

  it("draws a choice at once and keeps it for the next open", () => {
    flush(() => setTheme("dark"));
    expect(themePreference()).toBe("dark");
    expect(resolvedTheme()).toBe("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(themeMeta()?.content).toBe(DARK_THEME_COLOR);
    expect(localStorage.getItem(THEME_STORAGE_KEY)).toBe("dark");

    flush(() => setTheme("light"));
    expect(resolvedTheme()).toBe("light");
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(themeMeta()?.content).toBe(LIGHT_THEME_COLOR);
    expect(localStorage.getItem(THEME_STORAGE_KEY)).toBe("light");
  });

  it("follows the device while System is chosen and not when pinned", () => {
    const device = stubMatchMedia({ theme: "light" });
    try {
      flush(() => setTheme("system"));
      const stop = watchSystemTheme();
      expect(document.documentElement.dataset.theme).toBe("light");

      // The device turns dark, and the open client follows it.
      flush(() => device.setTheme("dark"));
      expect(resolvedTheme()).toBe("dark");
      expect(document.documentElement.dataset.theme).toBe("dark");

      // A pinned Light ignores the device.
      flush(() => setTheme("light"));
      flush(() => device.setTheme("light"));
      flush(() => device.setTheme("dark"));
      expect(resolvedTheme()).toBe("light");
      expect(document.documentElement.dataset.theme).toBe("light");

      stop();
      expect(device.listenerCount(THEME_MEDIA_QUERY)).toBe(0);
    } finally {
      // Restore before `afterEach` runs `setTheme("system")`, since Vitest runs
      // `afterEach` ahead of `onTestFinished`.
      device.restore();
    }
  });

  it("reads the one key the pre-paint script writes", async () => {
    expect(document.documentElement.dataset.theme).toBe("light");
    // A stored value under a different key is not this client's choice.
    localStorage.setItem(`${THEME_STORAGE_KEY}Choice`, "dark");
    vi.resetModules();
    const fresh = await import("./theme");
    expect(fresh.themePreference()).toBe("system");
    expect(localStorage.getItem(`${THEME_STORAGE_KEY}Choice`)).toBe("dark");
  });

  it("opens on the theme the stored choice and the pre-paint script name", async () => {
    // What the browser holds when a page opens: the stored Dark choice, and the
    // theme the inline script named on the document before any module ran.
    localStorage.setItem(THEME_STORAGE_KEY, "dark");
    document.documentElement.dataset.theme = "dark";
    vi.resetModules();
    const fresh = await import("./theme");
    expect(fresh.themePreference()).toBe("dark");
    expect(fresh.resolvedTheme()).toBe("dark");
    // Loading the module does not paint the default first: the named theme
    // stays what the first paint carried.
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(themeMeta()?.content).toBe(DARK_THEME_COLOR);
  });

  it("syncs explicit theme choices to the desktop shell without echoing desktop updates back", () => {
    const setDesktopTheme = vi.fn();
    stubDesktopBridge({ setTheme: setDesktopTheme });

    flush(() => setTheme("dark"));
    expect(setDesktopTheme).toHaveBeenCalledWith("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");

    setDesktopTheme.mockClear();
    flush(() => applyDesktopTheme("light"));
    expect(setDesktopTheme).not.toHaveBeenCalled();
    expect(themePreference()).toBe("light");
    expect(document.documentElement.dataset.theme).toBe("light");
  });
});
