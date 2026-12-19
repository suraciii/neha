import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setLocale } from "@/shared/i18n";
import {
  applyDesktopTimeZone,
  refreshSystemTimeZone,
  setTimeZonePreference,
  timeZonePreference,
} from "@/shared/lib/format";
import { closeShortcutLayer, shortcutFor } from "@/shared/lib/interaction";
import TimeZonePicker from "./TimeZonePicker";

function popover(): HTMLElement {
  // The picker is portaled, so it lives beside the rendered view.
  const element = document.querySelector<HTMLElement>(".combobox__popover");
  if (!element) throw new Error("no time zone popover");
  return element;
}

function searchField(): HTMLInputElement {
  const input = popover().querySelector<HTMLInputElement>('input[role="combobox"]');
  if (!input) throw new Error("no search field");
  return input;
}

function optionLabels(): string[] {
  return [...popover().querySelectorAll<HTMLElement>(".combobox__option-label")].map(
    (node) => node.textContent ?? "",
  );
}

function typeSearch(value: string) {
  flush(() => fireEvent.input(searchField(), { target: { value } }));
}

function openPicker(view: ReturnType<typeof render>) {
  const trigger = view.getByRole<HTMLButtonElement>("button", { name: "Time zone" });
  flush(() => fireEvent.click(trigger));
  return { trigger, search: searchField() };
}

// A renderer whose no-argument Intl formatter cannot name a zone, while every
// explicit zone keeps the real ICU rules.
function mockDeviceWithoutTimeZone(): () => void {
  const original = Intl.DateTimeFormat;
  const replacement = function (
    this: unknown,
    locale?: string | string[],
    options?: Intl.DateTimeFormatOptions,
  ) {
    if (locale === undefined && options === undefined) {
      throw new Error("The device cannot name a time zone.");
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

// Full ICU enumeration is covered in timeZone.test.ts; picker UI tests use a
// small representative set covering standard, localized, and quarter-hour zones.
const TEST_TIME_ZONES = [
  "America/New_York",
  "Asia/Shanghai",
  "Asia/Tokyo",
  "Australia/Eucla",
  "Europe/London",
];

let supportedValuesSpy: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  supportedValuesSpy = vi.spyOn(Intl, "supportedValuesOf").mockReturnValue(TEST_TIME_ZONES);
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  applyDesktopTimeZone(null, null);
  flush(() => refreshSystemTimeZone());
  flush(() => setLocale("en-US"));
  setTimeZonePreference("system");
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("TimeZonePicker", () => {
  it("searches by IANA id, localized name, and UTC offset", async () => {
    const view = render(() => <TimeZonePicker />);
    const { search } = openPicker(view);
    await waitFor(() => expect(document.activeElement).toBe(search));
    expect(popover().querySelector('[role="listbox"]')?.getAttribute("aria-label")).toBe(
      "Time zone",
    );

    typeSearch("new york");
    expect(optionLabels().some((label) => label.includes("America/New_York"))).toBe(true);

    typeSearch("china standard");
    expect(optionLabels().some((label) => label.includes("Asia/Shanghai"))).toBe(true);
    expect(optionLabels().some((label) => label.includes("America/New_York"))).toBe(false);

    // A quarter-hour offset no zone name spells appears through its label.
    typeSearch("+08:45");
    expect(optionLabels().some((label) => label.includes("Australia/Eucla"))).toBe(true);

    typeSearch("zzzz");
    expect(optionLabels()).toHaveLength(0);
    expect(popover().querySelector(".empty-state__title")?.textContent).toBe(
      "No matches for “zzzz”.",
    );

    // The words for the default answer find it too.
    typeSearch("current system time zone");
    expect(within(popover()).getByRole("option", { name: /Follow system/ })).toBeTruthy();
  });

  it("names the desktop's zone when the browser cannot name one", () => {
    const restore = mockDeviceWithoutTimeZone();
    try {
      flush(() => refreshSystemTimeZone());
      flush(() => applyDesktopTimeZone(null, "America/New_York"));

      const view = render(() => <TimeZonePicker />);
      expect(view.getByRole("button", { name: "Time zone" }).textContent).toMatch(
        /^Follow system \(America\/New_York · UTC[+-]0[45]:00\)/,
      );
    } finally {
      restore();
      flush(() => refreshSystemTimeZone());
      flush(() => applyDesktopTimeZone(null, null));
    }
  });

  it("pins a zone, marks it selected, and returns to following the system", async () => {
    const view = render(() => <TimeZonePicker />);
    const trigger = view.getByRole<HTMLButtonElement>("button", { name: "Time zone" });
    expect(trigger.textContent).toMatch(/^Follow system \(.+ · UTC[+-]\d{2}:\d{2}\)/);
    expect(trigger.getAttribute("aria-expanded")).toBe("false");

    openPicker(view);
    typeSearch("shanghai");
    flush(() => fireEvent.click(within(popover()).getByRole("option", { name: /Asia\/Shanghai/ })));
    expect(timeZonePreference()).toBe("Asia/Shanghai");
    expect(localStorage.getItem("neha.time_zone")).toBe("Asia/Shanghai");
    expect(trigger.textContent).toContain("Asia/Shanghai · UTC+08:00");
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(document.activeElement).toBe(trigger));

    flush(() => fireEvent.click(trigger));
    const picked = within(popover()).getByRole("option", { name: /Asia\/Shanghai/ });
    expect(picked.getAttribute("aria-selected")).toBe("true");
    expect(picked.querySelector(".combobox__check")).not.toBeNull();
    const follow = within(popover()).getByRole("option", { name: /Follow system/ });
    expect(follow.getAttribute("aria-selected")).toBe("false");

    flush(() => fireEvent.click(follow));
    expect(timeZonePreference()).toBe("system");
    expect(localStorage.getItem("neha.time_zone")).toBeNull();
    expect(trigger.textContent).toMatch(/^Follow system \(/);
  });

  it("moves the highlight with Arrow keys and selects with Enter", async () => {
    const view = render(() => <TimeZonePicker />);
    const { trigger, search } = openPicker(view);

    // An empty search starts highlighted on Follow system, the current choice.
    expect(popover().querySelector('[role="option"][data-active="true"]')?.textContent).toContain(
      "Follow system",
    );

    // Typing resets the highlight to the only match.
    typeSearch("shanghai");
    expect(popover().querySelector('[role="option"][data-active="true"]')?.textContent).toContain(
      "Asia/Shanghai",
    );

    flush(() => fireEvent.keyDown(search, { key: "Enter" }));
    expect(timeZonePreference()).toBe("Asia/Shanghai");
    expect(document.querySelector(".combobox__popover")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("closes on Escape and returns focus to the trigger", async () => {
    const view = render(() => <TimeZonePicker />);
    const { trigger, search } = openPicker(view);
    typeSearch("shanghai");

    flush(() => fireEvent.keyDown(search, { key: "Escape" }));
    expect(document.querySelector(".combobox__popover")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("leaves composing keys to the input method", () => {
    // The client installs one shortcut listener. This harness keeps that same
    // dispatch path, so a composing press that leaked through would reach the
    // Settings fallback or close the picker's layer, not just the panel.
    const settingsEscape = vi.fn();
    const onKeyDown = (event: KeyboardEvent) => {
      const press = shortcutFor(event);
      if (press?.id !== "escape" || event.defaultPrevented) return;
      if (!closeShortcutLayer()) settingsEscape();
      event.preventDefault();
    };
    document.addEventListener("keydown", onKeyDown);
    try {
      const view = render(() => <TimeZonePicker />);
      const { search } = openPicker(view);
      typeSearch("shanghai");

      // A composing Escape cancels the IME candidates: it must neither clear a
      // typed query nor bubble up to close the picker.
      flush(() => fireEvent.keyDown(search, { key: "Escape", isComposing: true }));
      expect(search.value).toBe("shanghai");
      expect(document.querySelector(".combobox__popover")).not.toBeNull();
      flush(() => fireEvent.keyDown(search, { key: "Escape", keyCode: 229 }));
      expect(search.value).toBe("shanghai");
      expect(document.querySelector(".combobox__popover")).not.toBeNull();
      expect(settingsEscape).not.toHaveBeenCalled();
      typeSearch("");
      flush(() => fireEvent.keyDown(search, { key: "Escape", isComposing: true }));
      expect(document.querySelector(".combobox__popover")).not.toBeNull();

      // Enter confirms the composition; a highlighted row must not be chosen.
      flush(() => fireEvent.keyDown(search, { key: "ArrowDown" }));
      expect(popover().querySelector('[role="option"][data-active="true"]')).not.toBeNull();
      flush(() => fireEvent.keyDown(search, { key: "Enter", isComposing: true }));
      expect(timeZonePreference()).toBe("system");
      expect(document.querySelector(".combobox__popover")).not.toBeNull();
      flush(() => fireEvent.keyDown(search, { key: "Enter", keyCode: 229 }));
      expect(timeZonePreference()).toBe("system");
      expect(document.querySelector(".combobox__popover")).not.toBeNull();
      expect(settingsEscape).not.toHaveBeenCalled();
    } finally {
      document.removeEventListener("keydown", onKeyDown);
    }
  });

  it("builds the zone list only when the picker opens", () => {
    // An untouched locale and preference pair stays off the 15-minute cache.
    flush(() => setLocale("zh-CN"));
    flush(() => setTimeZonePreference("Asia/Tokyo"));
    supportedValuesSpy.mockClear();

    const view = render(() => <TimeZonePicker />);
    const trigger = view.getByRole("button", { name: "时区" });
    expect(trigger.textContent).toContain("Asia/Tokyo · UTC+09:00");
    expect(supportedValuesSpy).not.toHaveBeenCalled();
    expect(document.querySelector(".combobox__popover")).toBeNull();

    flush(() => fireEvent.click(trigger));
    expect(supportedValuesSpy).toHaveBeenCalledWith("timeZone");
    expect(optionLabels().length).toBeGreaterThanOrEqual(TEST_TIME_ZONES.length);
  });
});
