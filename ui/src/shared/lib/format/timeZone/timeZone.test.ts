import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  applyDesktopTimeZone,
  detectBrowserTimeZone,
  effectiveSessionTimeZone,
  effectiveTimeZone,
  listTimeZones,
  setTimeZonePreference,
  subscribeEffectiveTimeZone,
  TIME_ZONE_STORAGE_KEY,
  timeZoneOffsetLabel,
  timeZonePreference,
  validTimeZone,
} from "./timeZone";

afterEach(() => {
  vi.useRealTimers();
  applyDesktopTimeZone(null, null);
  localStorage.removeItem(TIME_ZONE_STORAGE_KEY);
});

// Replaces the no-argument Intl formatter, which is how the module asks the
// device for its zone, while every explicit zone keeps the real ICU rules.
function mockBrowserTimeZone(read: () => string | null): () => void {
  const original = Intl.DateTimeFormat;
  const replacement = function (
    this: unknown,
    locale?: string | string[],
    options?: Intl.DateTimeFormatOptions,
  ) {
    if (locale === undefined && options === undefined) {
      const timeZone = read();
      if (timeZone === null) throw new Error("The device cannot name a time zone.");
      return { resolvedOptions: () => ({ timeZone }) };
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

describe("validTimeZone", () => {
  it("accepts the IANA shapes the Space accepts and keeps modern names", () => {
    expect(validTimeZone("UTC")).toBe("UTC");
    expect(validTimeZone("Etc/UTC")).toBe("UTC");
    expect(validTimeZone("EST5EDT")).toBe("EST5EDT");
    expect(validTimeZone("est5edt")).toBe("EST5EDT");
    expect(validTimeZone("GMT")).toBe("GMT");
    expect(validTimeZone("Asia/Shanghai")).toBe("Asia/Shanghai");
    expect(validTimeZone("asia/shanghai")).toBe("Asia/Shanghai");
    expect(validTimeZone("Asia/Kolkata")).toBe("Asia/Kolkata");
    expect(validTimeZone("Europe/Kyiv")).toBe("Europe/Kyiv");
    expect(validTimeZone(" America/New_York ")).toBe("America/New_York");
  });

  it("rejects offsets, ICU legacy prefixes, and anything Intl will not load", () => {
    for (const value of [
      "+08:00",
      "-05:00",
      "SystemV/EST5",
      "UTC+8",
      "GMT+8",
      "Z",
      "Not/A_Zone",
      "",
      "   ",
      "A".repeat(65),
      42,
      null,
      undefined,
    ]) {
      expect(validTimeZone(value), String(value)).toBeNull();
    }
  });
});

describe("the time zone preference", () => {
  it("follows the device until the reader pins a zone", () => {
    const detected = detectBrowserTimeZone();
    expect(timeZonePreference()).toBe("system");
    expect(effectiveTimeZone()).toBe(detected ?? "UTC");
    expect(effectiveSessionTimeZone()).toBe(detected);
  });

  it("pins a valid zone, ignores an invalid one, and returns to the device", () => {
    const detected = detectBrowserTimeZone();
    const pinned = detected === "Asia/Shanghai" ? "Europe/Paris" : "Asia/Shanghai";
    const announced: Array<string | null> = [];
    const stop = subscribeEffectiveTimeZone((next) => announced.push(next));
    try {
      flush(() => setTimeZonePreference(pinned));
      expect(timeZonePreference()).toBe(pinned);
      expect(localStorage.getItem(TIME_ZONE_STORAGE_KEY)).toBe(pinned);
      expect(effectiveTimeZone()).toBe(pinned);
      expect(effectiveSessionTimeZone()).toBe(pinned);

      flush(() => setTimeZonePreference("+08:00"));
      expect(timeZonePreference()).toBe(pinned);
      expect(localStorage.getItem(TIME_ZONE_STORAGE_KEY)).toBe(pinned);

      flush(() => setTimeZonePreference("system"));
      expect(timeZonePreference()).toBe("system");
      expect(localStorage.getItem(TIME_ZONE_STORAGE_KEY)).toBeNull();
      expect(effectiveSessionTimeZone()).toBe(detected);
      expect(announced).toEqual([pinned, detected]);
    } finally {
      stop();
    }
  });

  it("falls back to the desktop's system zone when the device cannot name one", async () => {
    const restore = mockBrowserTimeZone(() => null);
    try {
      vi.resetModules();
      localStorage.removeItem(TIME_ZONE_STORAGE_KEY);
      const fresh = await import("./timeZone");
      expect(fresh.detectBrowserTimeZone()).toBeNull();
      expect(fresh.effectiveTimeZone()).toBe("UTC");
      expect(fresh.systemTimeZone()).toBe("UTC");

      flush(() => fresh.applyDesktopTimeZone(null, "America/New_York"));
      expect(fresh.timeZonePreference()).toBe("system");
      expect(fresh.systemTimeZone()).toBe("America/New_York");
      expect(fresh.effectiveTimeZone()).toBe("America/New_York");
      expect(fresh.effectiveSessionTimeZone()).toBe("America/New_York");
    } finally {
      restore();
    }
  });

  it("re-reads the device when the page returns to the foreground", async () => {
    let zone: string | null = "Asia/Shanghai";
    const restore = mockBrowserTimeZone(() => zone);
    try {
      vi.resetModules();
      localStorage.removeItem(TIME_ZONE_STORAGE_KEY);
      const fresh = await import("./timeZone");
      expect(fresh.effectiveTimeZone()).toBe("Asia/Shanghai");

      const announced: Array<string | null> = [];
      const stop = fresh.subscribeEffectiveTimeZone((next) => announced.push(next));
      try {
        zone = "America/New_York";
        flush(() => fresh.refreshSystemTimeZone());
        expect(fresh.effectiveTimeZone()).toBe("America/New_York");
        expect(fresh.effectiveSessionTimeZone()).toBe("America/New_York");
        expect(announced).toEqual(["America/New_York"]);

        // The same zone again is not a change.
        flush(() => fresh.refreshSystemTimeZone());
        expect(announced).toEqual(["America/New_York"]);
      } finally {
        stop();
      }
    } finally {
      restore();
    }
  });
});

describe("listTimeZones", () => {
  it("labels fractional offsets and omits a generic name that only repeats the offset", () => {
    // January keeps Chatham on +13:45 and St. John's on -03:30, so the offsets
    // in the plan are asserted the same way on every machine and season.
    vi.useFakeTimers({ now: new Date("2026-01-15T12:00:00Z") });
    flush(() => setTimeZonePreference("Asia/Kolkata"));
    const options = listTimeZones("en-US");
    const byId = new Map(options.map((option) => [option.id, option]));

    expect(byId.get("UTC")).toMatchObject({
      offsetMinutes: 0,
      offsetLabel: "UTC+00:00",
      localizedName: "",
    });
    expect(byId.get("Asia/Kolkata")).toMatchObject({
      offsetMinutes: 330,
      offsetLabel: "UTC+05:30",
    });
    expect(byId.get("Pacific/Chatham")).toMatchObject({
      offsetMinutes: 825,
      offsetLabel: "UTC+13:45",
    });
    expect(byId.get("America/St_Johns")).toMatchObject({
      offsetMinutes: -210,
      offsetLabel: "UTC-03:30",
    });

    // Sorted by UTC offset, then by IANA id.
    for (let index = 1; index < options.length; index += 1) {
      const previous = options[index - 1];
      const current = options[index];
      expect(previous).toBeDefined();
      expect(current).toBeDefined();
      if (previous === undefined || current === undefined) continue;
      expect(
        previous.offsetMinutes < current.offsetMinutes ||
          (previous.offsetMinutes === current.offsetMinutes && previous.id <= current.id),
      ).toBe(true);
    }

    // GMT's generic name is its offset too, so only the offset label remains.
    flush(() => setTimeZonePreference("GMT"));
    const withGmt = new Map(listTimeZones("en-US").map((option) => [option.id, option]));
    expect(withGmt.get("GMT")).toMatchObject({
      offsetMinutes: 0,
      offsetLabel: "UTC+00:00",
      localizedName: "",
    });
  });

  it("searches by IANA id, underscored words, localized name, and offset", () => {
    // A fixed January clock keeps New York on -05:00, so the offset terms
    // searched here do not change with the season the suite runs in.
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(new Date("2026-01-15T12:00:00Z"));
    flush(() => setTimeZonePreference("Asia/Shanghai"));
    const byId = new Map(listTimeZones("zh-CN").map((option) => [option.id, option]));
    const newYork = byId.get("America/New_York");
    expect(newYork?.offsetLabel).toBe("UTC-05:00");
    expect(newYork?.searchText).toContain("new york");
    expect(newYork?.searchText).toContain("-5");
    expect(newYork?.searchText).toContain("-05:00");

    const shanghai = byId.get("Asia/Shanghai");
    expect(shanghai?.localizedName).toBe("中国标准时间");
    expect(shanghai?.searchText).toContain("中国标准时间");
    expect(shanghai?.searchText).toContain("utc+8");
    expect(shanghai?.searchText).toContain("+08:00");
    expect(shanghai?.searchText).toContain("gmt+8");
  });

  it("labels one zone's offset without building the full list", () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(new Date("2026-01-15T12:00:00Z"));
    expect(timeZoneOffsetLabel("UTC")).toBe("UTC+00:00");
    expect(timeZoneOffsetLabel("Asia/Shanghai")).toBe("UTC+08:00");
    expect(timeZoneOffsetLabel("Asia/Kolkata")).toBe("UTC+05:30");
    expect(timeZoneOffsetLabel("+08:00")).toBeNull();
    expect(timeZoneOffsetLabel("Not/A_Zone")).toBeNull();
  });
});
