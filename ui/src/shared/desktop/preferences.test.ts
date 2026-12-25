import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { applyDesktopLocale, locale, localePreference, systemLocale } from "@/shared/i18n";
import {
  applyDesktopTimeZone,
  effectiveTimeZone,
  refreshSystemTimeZone,
  setTimeZonePreference,
  TIME_ZONE_STORAGE_KEY,
  timeZonePreference,
} from "@/shared/lib/format";
import {
  applyDesktopTheme,
  resolvedTheme,
  THEME_STORAGE_KEY,
  themePreference,
} from "@/shared/lib/interaction";
import { stubDesktopBridge } from "@/test/browserEnv";
import { hydrateDesktopPreferences } from "./preferences";
import type { DesktopPreferences } from "./spaces";

type BridgeStub = {
  getPreferences?: () => Promise<DesktopPreferences | null>;
  setLocale?: (locale: "en-US" | "zh-CN" | null) => unknown;
  setTimeZone?: (timeZone: string | null) => unknown;
  setTheme?: (theme: "system" | "light" | "dark") => unknown;
  onPreferencesChanged?: (callback: (preferences: DesktopPreferences) => void) => () => void;
};

function installBridge(value: BridgeStub) {
  stubDesktopBridge(value);
}

function preferences(overrides: Partial<DesktopPreferences> = {}): DesktopPreferences {
  return {
    locale: "zh-CN",
    timeZone: "Asia/Shanghai",
    theme: "system",
    systemLocale: "zh-CN",
    systemTimeZone: "Asia/Shanghai",
    ...overrides,
  };
}

// Replaces the no-argument Intl formatter, which is how the module asks the
// device for its zone, while explicit zone lookups keep the real ICU rules.
function mockBrowserTimeZone(zone: string): () => void {
  const original = Intl.DateTimeFormat;
  const replacement = function (
    this: unknown,
    locale?: string | string[],
    options?: Intl.DateTimeFormatOptions,
  ) {
    if (locale === undefined && options === undefined) {
      return { resolvedOptions: () => ({ timeZone: zone }) };
    }
    return locale === undefined ? new original() : new original(locale, options);
  };
  Object.defineProperty(Intl, "DateTimeFormat", {
    configurable: true,
    writable: true,
    value: replacement,
  });
  return () => {
    Object.defineProperty(Intl, "DateTimeFormat", {
      configurable: true,
      writable: true,
      value: original,
    });
  };
}

afterEach(() => {
  flush(() => applyDesktopLocale(null, "en-US"));
  applyDesktopTimeZone(null, null);
  flush(() => applyDesktopTheme("system"));
  localStorage.clear();
  vi.useRealTimers();
});

describe("hydrateDesktopPreferences", () => {
  it("applies a broadcast preference without sending anything back", async () => {
    // The first hydrate in this file: the module installs one listener per
    // window, which every later case in the same window reuses.
    let listener: ((next: DesktopPreferences) => void) | undefined;
    const setLocale = vi.fn();
    const setTimeZone = vi.fn();
    const setTheme = vi.fn();
    installBridge({
      getPreferences: async () =>
        preferences({ locale: "en-US", timeZone: "America/New_York", theme: "light" }),
      setLocale,
      setTimeZone,
      setTheme,
      onPreferencesChanged: (callback) => {
        listener = callback;
        return () => {};
      },
    });

    await hydrateDesktopPreferences();
    expect(listener).toBeDefined();
    expect(document.documentElement.dataset.theme).toBe("light");

    flush(() =>
      listener?.(
        preferences({
          locale: null,
          timeZone: null,
          theme: "dark",
          systemLocale: "zh-CN",
          systemTimeZone: null,
        }),
      ),
    );

    expect(setLocale).not.toHaveBeenCalled();
    expect(setTimeZone).not.toHaveBeenCalled();
    expect(setTheme).not.toHaveBeenCalled();
    expect(locale()).toBe("zh-CN");
    expect(localePreference()).toBe("system");
    expect(localStorage.getItem("neha.locale")).toBeNull();
    expect(timeZonePreference()).toBe("system");
    expect(localStorage.getItem(TIME_ZONE_STORAGE_KEY)).toBeNull();
    expect(themePreference()).toBe("dark");
    expect(resolvedTheme()).toBe("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(localStorage.getItem(THEME_STORAGE_KEY)).toBe("dark");
  });

  it("restores the desktop's language and zone on a fresh origin", async () => {
    const getPreferences = vi.fn(async () => preferences());
    installBridge({ getPreferences, setLocale: vi.fn(), setTimeZone: vi.fn() });

    await hydrateDesktopPreferences();

    expect(getPreferences).toHaveBeenCalledTimes(1);
    expect(locale()).toBe("zh-CN");
    expect(systemLocale()).toBe("zh-CN");
    expect(localStorage.getItem("neha.locale")).toBe("zh-CN");
    expect(timeZonePreference()).toBe("Asia/Shanghai");
    expect(effectiveTimeZone()).toBe("Asia/Shanghai");
    expect(localStorage.getItem(TIME_ZONE_STORAGE_KEY)).toBe("Asia/Shanghai");
  });

  it("re-reads the desktop's system language when the window regains focus", async () => {
    let current = preferences({
      locale: "en-US",
      timeZone: "Asia/Shanghai",
      systemLocale: "en-US",
      systemTimeZone: "Asia/Shanghai",
    });
    const getPreferences = vi.fn(async () => current);
    const setLocale = vi.fn();
    const setTimeZone = vi.fn();
    installBridge({ getPreferences, setLocale, setTimeZone });

    await hydrateDesktopPreferences();
    expect(locale()).toBe("en-US");
    expect(systemLocale()).toBe("en-US");

    // The computer's language changed while the window was in the background,
    // and the saved preference still follows the system.
    current = preferences({
      locale: null,
      timeZone: null,
      systemLocale: "zh-CN",
      systemTimeZone: "Asia/Shanghai",
    });
    window.dispatchEvent(new Event("focus"));
    // Let the re-read resolve and the new language reach the document.
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(getPreferences).toHaveBeenCalledTimes(2);
    expect(systemLocale()).toBe("zh-CN");
    expect(locale()).toBe("zh-CN");
    expect(localePreference()).toBe("system");
    expect(document.documentElement.lang).toBe("zh-CN");
    expect(localStorage.getItem("neha.locale")).toBeNull();
    expect(setLocale).not.toHaveBeenCalled();
    expect(setTimeZone).not.toHaveBeenCalled();
  });

  it("starts the page when the shell never answers", async () => {
    vi.useFakeTimers();
    try {
      installBridge({ getPreferences: () => new Promise<DesktopPreferences | null>(() => {}) });
      const hydration = hydrateDesktopPreferences();
      await vi.advanceTimersByTimeAsync(500);
      await expect(hydration).resolves.toBeUndefined();
    } finally {
      vi.useRealTimers();
    }
  });

  it("starts the page when the shell's call fails", async () => {
    installBridge({
      getPreferences: async () => {
        throw new Error("The shell is going away.");
      },
    });
    await expect(hydrateDesktopPreferences()).resolves.toBeUndefined();
    expect(locale()).toBe("en-US");
  });

  it("refreshes the device zone when the window regains focus", async () => {
    // A browser: hydrating only binds the foreground listeners.
    await hydrateDesktopPreferences();
    const restore = mockBrowserTimeZone("America/New_York");
    try {
      flush(() => window.dispatchEvent(new Event("focus")));
      expect(effectiveTimeZone()).toBe("America/New_York");
    } finally {
      restore();
      // Put the signal back to the real device zone for the next case.
      flush(() => refreshSystemTimeZone());
      flush(() => setTimeZonePreference("system"));
    }
  });
});
