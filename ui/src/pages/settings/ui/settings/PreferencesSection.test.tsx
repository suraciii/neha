import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { dictationPolishEnabled, voiceSessionMode } from "@/shared/audio";
import { applyDesktopLocale, locale, localePreference, setLocalePreference } from "@/shared/i18n";
import { setTimeZonePreference, timeZonePreference } from "@/shared/lib/format";
import { setTheme } from "@/shared/lib/interaction";
import PreferencesSection from "./PreferencesSection";

function renderSection(extra: Partial<Parameters<typeof PreferencesSection>[0]> = {}) {
  return render(() => (
    <PreferencesSection
      shown
      inFlightMode="steer"
      busy={false}
      onInFlightMode={async () => true}
      onNote={() => {}}
      {...extra}
    />
  ));
}

function foldSummary(view: ReturnType<typeof renderSection>, label: RegExp): HTMLElement {
  const found = Array.from(
    view.container.querySelectorAll<HTMLElement>("summary.disclosure__trigger"),
  ).find((element) => label.test(element.textContent ?? ""));
  if (!found) throw new Error(`no disclosure matching ${label}`);
  return found;
}

function timeZonePopover(): HTMLElement {
  const element = document.querySelector<HTMLElement>(".combobox__popover");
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

beforeEach(() => {
  vi.spyOn(Intl, "supportedValuesOf").mockReturnValue([
    "America/New_York",
    "Asia/Shanghai",
    "Europe/London",
  ]);
});

afterEach(() => {
  cleanup();
  flush(() => applyDesktopLocale(null, "en-US"));
  flush(() => setTheme("system"));
  setTimeZonePreference("system");
  localStorage.clear();
  Reflect.deleteProperty(window, "nehaDesktop");
  vi.restoreAllMocks();
});

describe("PreferencesSection", () => {
  it("folds the synced sending choice to the confirmed value", () => {
    const view = renderSection();

    // The consequences are visible before the options: the row states the
    // current value and what it means, and no radio is on the page yet.
    const sending = foldSummary(view, /While a Bot is working/);
    expect(sending.getAttribute("aria-expanded")).toBe("false");
    expect(sending.textContent).toContain("Join the current work");
    expect(sending.textContent).not.toContain("Joins the Run that is already working.");
    expect(view.queryByRole("radio")).toBeNull();

    flush(() => fireEvent.click(sending));
    expect(sending.getAttribute("aria-expanded")).toBe("true");
    expect(view.getAllByRole("radio")).toHaveLength(2);
  });

  it("leaves approval mode in Settings → Approvals", () => {
    const view = renderSection();
    expect(view.container.querySelector('input[name="approval_mode"]')).toBeNull();
    expect(view.container.querySelector('input[name="run_details"]')).toBeNull();
    expect(foldSummary(view, /While a Bot is working/)).toBeTruthy();
    expect(view.queryByRole("button", { name: /Approvals/ })).toBeNull();
  });

  it("keeps the Automations pause off Preferences: the Automations page owns it", () => {
    const view = renderSection();
    expect(view.queryByRole("switch", { name: /Automations/ })).toBeNull();
    expect(view.container.querySelector('[name="automations_running"]')).toBeNull();
    expect(view.queryByText("Automations")).toBeNull();
  });

  it("groups choices by where they survive in the app and in a browser", () => {
    const restore = installDesktopBridge();
    try {
      const desktop = renderSection();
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

    const browser = renderSection();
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
      const view = renderSection();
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

    const view = renderSection();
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
    const view = renderSection();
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

  it("offers System, Light, and Dark theme choices and applies them at once", () => {
    const view = renderSection();
    const themeChoices = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>('fieldset[aria-label="Theme"] button'),
    );
    expect(themeChoices.map((item) => item.textContent?.trim())).toEqual([
      "System",
      "Light",
      "Dark",
    ]);
    expect(themeChoices[0]?.getAttribute("aria-pressed")).toBe("true");
    expect(document.documentElement.dataset.theme).toBe("light");

    flush(() => fireEvent.click(themeChoices[2] as HTMLButtonElement));
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(localStorage.getItem("neha.theme")).toBe("dark");
    expect(themeChoices[2]?.getAttribute("aria-pressed")).toBe("true");

    flush(() => fireEvent.click(themeChoices[1] as HTMLButtonElement));
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(localStorage.getItem("neha.theme")).toBe("light");
  });

  it("keeps tidy-dictation on by default and remembers the choice on this device", () => {
    localStorage.removeItem("neha.voice.dictation.polish");
    const first = renderSection();
    const tidy = () =>
      first.getByRole<HTMLInputElement>("switch", {
        name: "Tidy spoken dictation automatically",
      });
    expect(tidy().checked).toBe(true);
    expect(dictationPolishEnabled()).toBe(true);

    flush(() => fireEvent.click(tidy()));
    expect(tidy().checked).toBe(false);
    expect(dictationPolishEnabled()).toBe(false);
    expect(localStorage.getItem("neha.voice.dictation.polish")).toBe("false");
    first.unmount();

    const second = renderSection();
    const again = second.getByRole<HTMLInputElement>("switch", {
      name: "Tidy spoken dictation automatically",
    });
    expect(again.checked).toBe(false);
    flush(() => fireEvent.click(again));
    expect(again.checked).toBe(true);
    expect(dictationPolishEnabled()).toBe(true);
  });

  it("lets a solo Local Owner rename the Space in Preferences", async () => {
    const [draft, setDraft] = createSignal<string | null>(null);
    const onRenameSpace = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({
      soloLocal: true,
      canRenameSpace: true,
      spaceName: "DESKTOP-7K2M9Q",
      spaceNameDraft: draft,
      onSpaceNameDraft: setDraft,
      onRenameSpace,
      onNote,
    });

    expect(view.getByText("DESKTOP-7K2M9Q")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Edit" })));
    const input = view.getByRole("textbox", { name: "Space name" }) as HTMLInputElement;
    expect(input.value).toBe("DESKTOP-7K2M9Q");
    flush(() => fireEvent.input(input, { target: { value: "  Studio Mac  " } }));
    flush(() => fireEvent.submit(input.closest("form") as HTMLFormElement));

    await waitFor(() => expect(onRenameSpace).toHaveBeenCalledWith("Studio Mac"));
    await waitFor(() => expect(view.queryByRole("textbox", { name: "Space name" })).toBeNull());
    expect(onNote).toHaveBeenLastCalledWith("settings.general.spaceName.saved");
  });

  it("keeps the Space name editor out of a Hosted Preferences pane", () => {
    const view = renderSection({ spaceName: "Work" });
    expect(view.queryByText("Work")).toBeNull();
    expect(view.queryByRole("button", { name: "Edit" })).toBeNull();
  });

  it("hides the default voice conversation mode until voice_realtime is enabled", () => {
    const view = renderSection();
    expect(view.queryByRole("group", { name: "Default voice conversation mode" })).toBeNull();
    expect(view.getByRole("switch", { name: "Tidy spoken dictation automatically" })).toBeTruthy();
  });

  it("remembers the default voice conversation mode on this device", () => {
    const voiceLab = {
      key: "voice_realtime",
      scope: "user" as const,
      enabled: true,
      base_enabled: false,
      override_enabled: true,
      can_edit: true,
      locked_off: false,
      reason: "labs_opt_in" as const,
    };
    const first = renderSection({ labs: [voiceLab] });
    const group = first.getByRole("group", { name: "Default voice conversation mode" });
    const handsFree = within(group).getByRole<HTMLButtonElement>("button", { name: "Hands-free" });
    const hold = within(group).getByRole<HTMLButtonElement>("button", { name: "Hold to talk" });
    expect(handsFree.getAttribute("aria-pressed")).toBe("true");
    expect(voiceSessionMode()).toBe("hands_free");

    flush(() => fireEvent.click(hold));
    expect(hold.getAttribute("aria-pressed")).toBe("true");
    expect(voiceSessionMode()).toBe("push_to_talk");
    expect(localStorage.getItem("neha.voice.session.mode")).toBe("push_to_talk");
    first.unmount();

    const second = renderSection({ labs: [voiceLab] });
    const again = second.getByRole("group", { name: "Default voice conversation mode" });
    const stillHold = within(again).getByRole<HTMLButtonElement>("button", {
      name: "Hold to talk",
    });
    expect(stillHold.getAttribute("aria-pressed")).toBe("true");
    flush(() => fireEvent.click(within(again).getByRole("button", { name: "Hands-free" })));
    expect(voiceSessionMode()).toBe("hands_free");
  });
});
