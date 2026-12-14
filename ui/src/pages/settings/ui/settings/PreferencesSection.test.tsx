import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ApprovalMode } from "@/shared/api";
import { applyDesktopLocale, locale, localePreference, setLocalePreference } from "@/shared/i18n";
import { setTimeZonePreference, timeZonePreference } from "@/shared/lib/timeZone";
import PreferencesSection from "./PreferencesSection";

function renderSection(
  onApprovalMode: (mode: ApprovalMode) => Promise<boolean>,
  approvalMode: ApprovalMode = "never_ask",
  autoReviewAvailable: boolean | null = null,
) {
  return render(() => (
    <PreferencesSection
      shown
      inFlightMode="steer"
      approvalMode={approvalMode}
      autoReviewAvailable={autoReviewAvailable}
      busy={false}
      onInFlightMode={async () => true}
      onApprovalMode={onApprovalMode}
      onNote={() => {}}
    />
  ));
}

function choose(view: ReturnType<typeof renderSection>, label: string | RegExp) {
  flush(() => fireEvent.click(view.getByRole("button", { name: label })));
}

function timeZonePopover(): HTMLElement {
  const element = document.querySelector<HTMLElement>(".time-zone-picker__popover");
  if (!element) throw new Error("no time zone popover");
  return element;
}

// Stands in for the desktop shell's preload bridge: its presence is what
// moves language and time zone into the app's own scope.
function installDesktopBridge(): () => void {
  const previous = Object.getOwnPropertyDescriptor(window, "nehaDesktop");
  Object.defineProperty(window, "nehaDesktop", {
    configurable: true,
    writable: true,
    value: { getPreferences: async () => null },
  });
  return () => {
    if (previous) Object.defineProperty(window, "nehaDesktop", previous);
    else Reflect.deleteProperty(window, "nehaDesktop");
  };
}

afterEach(() => {
  cleanup();
  flush(() => applyDesktopLocale(null, "en-US"));
  setTimeZonePreference("system");
  localStorage.clear();
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("PreferencesSection", () => {
  it("folds each synced choice to the confirmed value", () => {
    const view = renderSection(async () => true, "standard");

    // The consequences are visible before the options: the row states the
    // current value and what it means, and no radio is on the page yet.
    const sending = view.getByRole("button", { name: /While a Bot is working/ });
    expect(sending.getAttribute("aria-expanded")).toBe("false");
    expect(sending.textContent).toContain("Join the current work");
    expect(sending.textContent).not.toContain("Joins the Run that is already working.");
    const approvals = view.getByRole("button", { name: /Approvals/ });
    expect(approvals.getAttribute("aria-expanded")).toBe("false");
    expect(approvals.textContent).toContain("Standard");
    expect(approvals.textContent).toContain("External writes and this machine ask first.");
    expect(view.queryByRole("radio")).toBeNull();

    choose(view, /While a Bot is working/);
    expect(sending.getAttribute("aria-expanded")).toBe("true");
    expect(view.getAllByRole("radio")).toHaveLength(2);
  });

  it("puts the confirmed mode back when an approval change is refused", async () => {
    const onApprovalMode = vi.fn(async () => false);
    const section = renderSection(onApprovalMode);
    choose(section, /Approvals/);

    const standard = section.getByRole("radio", { name: /Standard/ }) as HTMLInputElement;
    const minimal = section.getByRole("radio", { name: /Minimal prompts/ }) as HTMLInputElement;
    expect(standard.checked).toBe(false);
    expect(minimal.checked).toBe(true);

    fireEvent.change(standard, { target: { checked: true } });
    await waitFor(() => expect(onApprovalMode).toHaveBeenCalledWith("standard"));
    await waitFor(() => expect(standard.checked).toBe(false));
    expect(minimal.checked).toBe(true);
  });

  it("names what Auto review does instead when the Space has no review model", () => {
    const unavailable = renderSection(async () => true, "standard", false);
    choose(unavailable, /Approvals/);
    expect(
      unavailable.getByRole("radio", { name: /Auto review/ }).closest("label")?.textContent,
    ).toContain("no active review model configured yet; standard rules apply for now");
    unavailable.unmount();

    const available = renderSection(async () => true, "standard", true);
    choose(available, /Approvals/);
    expect(
      available.getByRole("radio", { name: /Auto review/ }).closest("label")?.textContent,
    ).toContain("The Space's review model judges a routine external write");
    expect(available.queryByText(/no active review model configured yet/)).toBeNull();
    available.unmount();

    // Selecting Auto when it cannot run keeps the fallback in the folded row.
    const selected = renderSection(async () => true, "auto", false);
    expect(selected.getByRole("button", { name: /Approvals/ }).textContent).toContain(
      "standard rules apply for now",
    );
  });

  it("groups choices by where they survive in the app and in a browser", () => {
    const restore = installDesktopBridge();
    try {
      const desktop = renderSection(async () => true);
      expect(desktop.getByRole("heading", { name: "This app" })).toBeTruthy();
      expect(desktop.getByText(/Saved by the app for every Space/)).toBeTruthy();
      expect(desktop.getByRole("heading", { name: "Display" })).toBeTruthy();
      expect(desktop.getByText(/may reset when the app reopens/)).toBeTruthy();
      expect(desktop.getByRole("heading", { name: "Synced across all devices" })).toBeTruthy();
      expect(desktop.queryByRole("heading", { name: "This browser only" })).toBeNull();

      // Language and time zone share the group the app itself persists.
      const appGroup = desktop
        .getByRole("heading", { name: "This app" })
        .closest(".settings-group");
      expect(appGroup?.textContent).toContain("Language");
      expect(appGroup?.textContent).toContain("Time zone");
      expect(desktop.getByRole("button", { name: "Time zone" })).toBeTruthy();
      desktop.unmount();
    } finally {
      restore();
    }

    const browser = renderSection(async () => true);
    expect(browser.getByRole("heading", { name: "This browser only" })).toBeTruthy();
    expect(browser.getByRole("heading", { name: "Synced across all devices" })).toBeTruthy();
    expect(browser.queryByRole("heading", { name: "This app" })).toBeNull();
    expect(browser.queryByRole("heading", { name: "Display" })).toBeNull();
  });

  it("keeps the browser grouping for an older desktop shell without getPreferences", () => {
    const previous = Object.getOwnPropertyDescriptor(window, "nehaDesktop");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      writable: true,
      value: { setLocale: async () => ({ ok: true }) },
    });
    try {
      const view = renderSection(async () => true);
      expect(view.getByRole("heading", { name: "This browser only" })).toBeTruthy();
      expect(view.queryByRole("heading", { name: "This app" })).toBeNull();
      expect(view.queryByRole("heading", { name: "Display" })).toBeNull();
    } finally {
      if (previous) Object.defineProperty(window, "nehaDesktop", previous);
      else Reflect.deleteProperty(window, "nehaDesktop");
    }
  });

  it("offers follow-system, English, and Chinese and follows the resolved system language", () => {
    // A Chinese device with an explicit English interface: the follow-system
    // option names what the device resolves to, not the page's language.
    flush(() => applyDesktopLocale(null, "zh-CN"));
    flush(() => setLocalePreference("en-US"));

    const view = renderSection(async () => true);
    const select = view.getByRole("combobox", { name: "Language" }) as HTMLSelectElement;
    expect(select.value).toBe("en-US");
    expect(select.options[0]?.textContent).toBe("Follow system (简体中文)");
    expect(Array.from(select.options).map((option) => option.value)).toEqual([
      "system",
      "en-US",
      "zh-CN",
    ]);

    flush(() => fireEvent.change(select, { target: { value: "system" } }));
    expect(localePreference()).toBe("system");
    expect(locale()).toBe("zh-CN");
    expect(localStorage.getItem("neha.locale")).toBeNull();

    flush(() => fireEvent.change(select, { target: { value: "en-US" } }));
    expect(localePreference()).toBe("en-US");
    expect(locale()).toBe("en-US");
    expect(localStorage.getItem("neha.locale")).toBe("en-US");

    flush(() => fireEvent.change(select, { target: { value: "zh-CN" } }));
    expect(localePreference()).toBe("zh-CN");
    expect(locale()).toBe("zh-CN");
  });

  it("pins a time zone from the row and restores following the system", async () => {
    const view = renderSection(async () => true);
    const trigger = view.getByRole<HTMLButtonElement>("button", { name: "Time zone" });
    expect(trigger.textContent).toMatch(/^Follow system \(/);

    flush(() => fireEvent.click(trigger));
    const search = within(timeZonePopover()).getByPlaceholderText(
      "Search region, time zone, or UTC offset…",
    );
    flush(() => fireEvent.input(search, { target: { value: "Shanghai" } }));
    flush(() =>
      fireEvent.click(within(timeZonePopover()).getByRole("option", { name: /Asia\/Shanghai/ })),
    );
    expect(timeZonePreference()).toBe("Asia/Shanghai");
    expect(trigger.textContent).toBe("Asia/Shanghai · UTC+08:00");
    await waitFor(() => expect(document.activeElement).toBe(trigger));

    flush(() => fireEvent.click(trigger));
    flush(() =>
      fireEvent.click(within(timeZonePopover()).getByRole("option", { name: /Follow system/ })),
    );
    expect(timeZonePreference()).toBe("system");
    expect(trigger.textContent).toMatch(/^Follow system \(/);
  });
});
