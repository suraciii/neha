import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardView, Bot, Group, LabFlagView, NotificationScope } from "@/shared/api";
import { dictationPolishEnabled, voiceSessionMode } from "@/shared/dictation";
import {
  applyDesktopLocale,
  locale,
  localePreference,
  setLocalePreference,
  t,
} from "@/shared/i18n";
import type { LabCopyEntry } from "@/shared/lib/flags";
import { setTimeZonePreference, timeZonePreference } from "@/shared/lib/format";
import { setTheme } from "@/shared/lib/interaction";
import type { DevicePushSettingController, DevicePushState } from "./DevicePushSetting";
import PreferencesSection, { type PreferencesFocusAnchor } from "./PreferencesSection";
import { createNotificationsSectionState } from "./sectionState";

const labCopy: Readonly<Record<string, LabCopyEntry>> = {
  test_user_lab: {
    title: "settings.labs.voiceRealtime.title",
    description: "settings.labs.voiceRealtime.description",
  },
  test_space_lab: {
    title: "settings.labs.localAppControl.title",
    description: "settings.labs.localAppControl.description",
  },
};

const userLab: LabFlagView = {
  key: "test_user_lab",
  scope: "user",
  enabled: true,
  base_enabled: false,
  override_enabled: true,
  can_edit: true,
  locked_off: false,
  reason: "labs_opt_in",
};

const spaceLab: LabFlagView = {
  key: "test_space_lab",
  scope: "space",
  enabled: true,
  base_enabled: false,
  override_enabled: true,
  can_edit: true,
  locked_off: false,
  reason: "labs_opt_in",
};

function pushController(state: DevicePushState): DevicePushSettingController {
  return {
    state: () => state,
    busy: () => false,
    error: () => null,
    permission: () => "default",
    initialise: async () => {},
    recheck: async () => state,
    enable: async () => {},
    turnOff: async () => {},
    retry: () => {},
    reset: () => {},
  };
}

function deviceText(view: ReturnType<typeof render>): string {
  return view.container.querySelector(".settings-notifications__device")?.textContent ?? "";
}

function renderSection(extra: Partial<Parameters<typeof PreferencesSection>[0]> = {}) {
  const notificationsState = extra.notificationsState ?? createNotificationsSectionState();
  return render(() => (
    <PreferencesSection
      shown
      inFlightMode="steer"
      busy={false}
      onInFlightMode={async () => true}
      onNote={() => {}}
      notificationsState={notificationsState}
      spaceMuted={false}
      onSpaceMuted={async () => true}
      devicePush={pushController("off")}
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

  it("leaves approval mode in Settings → Permissions", () => {
    const view = renderSection();
    expect(view.queryByRole("button", { name: /Approval mode/ })).toBeNull();
    expect(view.container.querySelector('input[name="run_details"]')).toBeNull();
    expect(foldSummary(view, /While a Bot is working/)).toBeTruthy();
    expect(view.queryByRole("button", { name: /Permissions/ })).toBeNull();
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

  it("folds Notifications after the browser group and hides individual mutes until one exists", () => {
    const view = renderSection();

    const headings = Array.from(view.container.querySelectorAll(".settings-group__title")).map(
      (heading) => heading.textContent?.trim(),
    );
    expect(headings).toEqual([
      "This browser only",
      "Notifications",
      "Synced across all devices",
      "Voice",
    ]);
    expect(view.getByRole("switch", { name: "Space notifications" })).toBeTruthy();
    expect(deviceText(view)).toContain("Only this browser.");
    expect(view.container.querySelector('[data-preferences-anchor="notifications"]')).toBeTruthy();
    expect(view.queryByText(/Individual mutes/)).toBeNull();
    expect(view.queryByRole("button", { name: "Unmute" })).toBeNull();
  });

  it("names the device push scope and why delivery is stopped at the control", () => {
    const off = renderSection({ devicePush: pushController("off") });
    expect(deviceText(off)).toContain("Only this browser.");
    off.unmount();

    const denied = renderSection({ devicePush: pushController("denied") });
    expect(deviceText(denied)).toContain("Notifications are blocked in your browser settings.");
    expect(denied.queryByRole("switch", { name: "Push notifications on this device" })).toBeNull();
    denied.unmount();

    const muted = renderSection({ spaceMuted: true, devicePush: pushController("on") });
    expect(
      (muted.getByRole("switch", { name: "Space notifications" }) as HTMLInputElement).checked,
    ).toBe(false);
    expect(deviceText(muted)).toContain(
      "This Space is muted; nothing arrives until you unmute it.",
    );
  });

  it("mutes the Space for every device from the one switch", async () => {
    const [spaceMuted, setSpaceMuted] = createSignal(true);
    const onSpaceMuted = vi.fn(async (muted: boolean) => {
      setSpaceMuted(muted);
      return true;
    });
    const view = render(() => (
      <PreferencesSection
        shown
        inFlightMode="steer"
        busy={false}
        onInFlightMode={async () => true}
        onNote={() => {}}
        notificationsState={createNotificationsSectionState()}
        spaceMuted={spaceMuted()}
        onSpaceMuted={onSpaceMuted}
        devicePush={pushController("on")}
      />
    ));
    const space = view.getByRole("switch", { name: "Space notifications" }) as HTMLInputElement;
    expect(space.checked).toBe(false);

    flush(() => fireEvent.click(space));

    await waitFor(() => expect(onSpaceMuted).toHaveBeenCalledWith(false));
    await waitFor(() => expect(space.checked).toBe(true));
    await waitFor(() => expect(deviceText(view)).toContain("Only this browser."));
  });

  it("lists individually muted Bots, Boards, and Groups and unmutes them", async () => {
    const onNotificationMute = vi.fn(async () => true);
    const view = renderSection({
      bots: [{ id: "b1", name: "Scout" } as unknown as Bot],
      boards: [{ board: "board1", name: "Launch Board" } as unknown as BoardView],
      groups: [{ id: "g1", name: "Launch Group" } as unknown as Group],
      notificationMuted: (scope: NotificationScope) =>
        scope.kind === "bot"
          ? scope.bot === "b1"
          : scope.kind === "board"
            ? scope.board === "board1"
            : scope.kind === "group" && scope.group === "g1",
      onNotificationMute,
    });

    const summary = foldSummary(view, /Individual mutes \(3\)/);
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(summary));
    expect(summary.getAttribute("aria-expanded")).toBe("true");

    expect(view.container.textContent).toContain("Scout");
    expect(view.container.textContent).toContain("Launch Board");
    const groupRow = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".row")).find(
      (row) => row.querySelector(".row__name")?.textContent === "Launch Group",
    );
    if (!groupRow) throw new Error("the muted Group row is missing");
    expect(groupRow.querySelector(".row__meta")?.textContent).toContain("Group");
    expect(groupRow.querySelector(".row__meta")?.textContent).toContain("Only me");
    const [firstUnmute] = view.getAllByRole<HTMLButtonElement>("button", { name: "Unmute" });
    if (!firstUnmute) throw new Error("the first muted row has no Unmute button");
    flush(() => fireEvent.click(firstUnmute));
    await waitFor(() =>
      expect(onNotificationMute).toHaveBeenCalledWith({ kind: "bot", bot: "b1" }, false),
    );
    flush(() => fireEvent.click(within(groupRow).getByRole("button", { name: "Unmute" })));
    await waitFor(() =>
      expect(onNotificationMute).toHaveBeenCalledWith({ kind: "group", group: "g1" }, false),
    );
  });

  it("shows an error when unmuting an individual object is refused", async () => {
    const onNotificationMute = vi.fn(async () => false);
    const view = renderSection({
      bots: [{ id: "b1", name: "Scout" } as unknown as Bot],
      notificationMuted: (scope: NotificationScope) => scope.kind === "bot" && scope.bot === "b1",
      onNotificationMute,
    });
    flush(() => fireEvent.click(foldSummary(view, /Individual mutes \(1\)/)));
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: t("settings.notifications.muted.unmute") })),
    );
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain(t("notify.error")));
    expect(onNotificationMute).toHaveBeenCalledWith({ kind: "bot", bot: "b1" }, false);
  });

  it("keeps personal Labs in Preferences and adds Space Labs only for known Space-scoped Labs", () => {
    const view = renderSection({
      memberCount: 2,
      labs: [userLab, spaceLab],
      labCopy,
      onSetLab: async () => true,
    });
    expect(view.getByRole("heading", { name: "Experimental features" })).toBeTruthy();
    expect(view.getByRole("switch", { name: "Real-time voice conversation" })).toBeTruthy();
    expect(view.getByRole("heading", { name: "Space experimental features" })).toBeTruthy();
    expect(view.getByRole("switch", { name: "Local app control" })).toBeTruthy();
    view.unmount();

    const unknown = renderSection({
      memberCount: 2,
      labs: [userLab, { ...spaceLab, key: "hidden_space_lab" }],
      labCopy,
      onSetLab: async () => true,
    });
    expect(unknown.queryByRole("heading", { name: "Space experimental features" })).toBeNull();
    expect(unknown.baseElement.textContent).not.toContain("hidden_space_lab");
  });

  it("asks the multi-member Space before turning a Space Lab off and disarms the dialog state", async () => {
    const [armed, setArmed] = createSignal<string | null>(null);
    const onSetLab = vi.fn(async () => true);
    const view = renderSection({
      memberCount: 2,
      labs: [spaceLab],
      labCopy,
      armedDisable: armed,
      setArmedDisable: setArmed,
      onSetLab,
    });

    const spaceSwitch = view.getByRole("switch", {
      name: "Local app control",
    }) as HTMLInputElement;
    expect(spaceSwitch.checked).toBe(true);
    flush(() => fireEvent.click(spaceSwitch));
    expect(armed()).toBe("test_space_lab");
    expect(onSetLab).not.toHaveBeenCalled();
    expect(
      view.getByText("Turning this off disables it for every Member in this Space."),
    ).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Turn off for everyone" })));
    await waitFor(() => expect(onSetLab).toHaveBeenCalledWith("test_space_lab", null));
    await waitFor(() => expect(armed()).toBeNull());
  });

  it("shows a read-only Space Lab badge to a regular Member", () => {
    const view = renderSection({
      memberCount: 2,
      labs: [{ ...spaceLab, can_edit: false }],
      labCopy,
      onSetLab: async () => true,
    });
    expect(view.getByRole("heading", { name: "Space experimental features" })).toBeTruthy();
    expect(view.container.querySelector('input[name="lab_test_space_lab"]')).toBeNull();
    expect(view.getByText("On")).toBeTruthy();
    expect(view.getByText("Only the Space Owner and Admins can change these.")).toBeTruthy();
  });

  it("folds Space Labs into the one list in a solo Local Space", () => {
    const view = renderSection({
      soloLocal: true,
      memberCount: 1,
      labs: [userLab, spaceLab],
      labCopy,
      onSetLab: async () => true,
    });
    expect(view.getAllByRole("heading", { name: "Experimental features" })).toHaveLength(1);
    expect(view.queryByRole("heading", { name: "Space experimental features" })).toBeNull();
    expect(view.getByRole("switch", { name: "Real-time voice conversation" })).toBeTruthy();
    expect(view.getByRole("switch", { name: "Local app control" })).toBeTruthy();
    expect(
      view.getByText("Try early capabilities in this Space. They may change or be removed."),
    ).toBeTruthy();
  });

  it("scrolls to the folded group on a deep link without touching history", async () => {
    const scrolled: string[] = [];
    const hadScroll = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      configurable: true,
      writable: true,
      value: function scrollIntoView(this: Element) {
        scrolled.push(
          this.getAttribute("data-preferences-anchor") ??
            this.querySelector(".settings-group__title")?.textContent?.trim() ??
            "",
        );
      },
    });
    const pushState = vi.spyOn(history, "pushState");
    const replaceState = vi.spyOn(history, "replaceState");
    const [shown, setShown] = createSignal(false);
    const [anchor, setAnchor] = createSignal<PreferencesFocusAnchor | null>("notifications");
    try {
      render(() => (
        <PreferencesSection
          shown={shown()}
          inFlightMode="steer"
          busy={false}
          onInFlightMode={async () => true}
          onNote={() => {}}
          notificationsState={createNotificationsSectionState()}
          spaceMuted={false}
          onSpaceMuted={async () => true}
          devicePush={pushController("off")}
          memberCount={2}
          labs={[userLab, spaceLab]}
          labCopy={labCopy}
          focusAnchor={anchor()}
        />
      ));
      await Promise.resolve();
      expect(scrolled).toEqual([]);

      flush(() => setShown(true));
      await waitFor(() => expect(scrolled).toEqual(["notifications"]));

      flush(() => setAnchor("space-labs"));
      await waitFor(() =>
        expect(scrolled).toEqual(["notifications", "Space experimental features"]),
      );

      flush(() => setAnchor("labs"));
      await waitFor(() =>
        expect(scrolled).toEqual([
          "notifications",
          "Space experimental features",
          "Experimental features",
        ]),
      );

      expect(pushState).not.toHaveBeenCalled();
      expect(replaceState).not.toHaveBeenCalled();
    } finally {
      if (hadScroll) Object.defineProperty(Element.prototype, "scrollIntoView", hadScroll);
      else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
    }
  });

  it("scrolls to Space Labs once feature flags arrive after a cold deep link", async () => {
    const scrolled: string[] = [];
    const hadScroll = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      configurable: true,
      writable: true,
      value: function scrollIntoView(this: Element) {
        scrolled.push(this.querySelector(".settings-group__title")?.textContent?.trim() ?? "");
      },
    });
    const [labs, setLabs] = createSignal<LabFlagView[]>([]);
    try {
      render(() => (
        <PreferencesSection
          shown={true}
          inFlightMode="steer"
          busy={false}
          onInFlightMode={async () => true}
          onNote={() => {}}
          notificationsState={createNotificationsSectionState()}
          spaceMuted={false}
          onSpaceMuted={async () => true}
          devicePush={pushController("off")}
          memberCount={2}
          labs={labs()}
          labCopy={labCopy}
          focusAnchor="space-labs"
        />
      ));
      await Promise.resolve();
      expect(scrolled).toEqual([]);

      // Flags arrive asynchronously: the Space Labs group mounts and scrolls once.
      flush(() => setLabs([userLab, spaceLab]));
      await waitFor(() => expect(scrolled).toEqual(["Space experimental features"]));

      // A subsequent flag refresh must not hijack the reader's scroll position.
      flush(() => setLabs([userLab, { ...spaceLab, enabled: true }]));
      await Promise.resolve();
      await Promise.resolve();
      expect(scrolled).toEqual(["Space experimental features"]);
    } finally {
      if (hadScroll) Object.defineProperty(Element.prototype, "scrollIntoView", hadScroll);
      else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
    }
  });

  it("gates desktop companion behind the Labs toggle and reveals orb and shortcut controls once enabled", async () => {
    const saved: Array<Record<string, unknown>> = [];
    let current = {
      supported: true,
      enabled: false,
      orbVisible: true,
      shortcut: null as string | null,
      defaultShortcut: "Alt+Space",
      effectiveShortcut: "Alt+Space",
      shortcutRegistered: false,
      shortcutError: null as "conflict" | null,
    };
    const previousDesktop = window.nehaDesktop;
    window.nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn(async () => "This computer"),
      hostedRoot: vi.fn(async () => null),
      openYourSpaces: vi.fn(async () => ({ ok: true })),
      onSpaceAttention: () => () => {},
      getPreferences: vi.fn(async () => null),
      getCompanionSettings: vi.fn(async () => current),
      setCompanionSettings: vi.fn(async (patch) => {
        saved.push(patch as Record<string, unknown>);
        if (typeof patch.enabled === "boolean") {
          current = {
            ...current,
            enabled: patch.enabled,
            shortcutRegistered: patch.enabled,
          };
        }
        if (typeof patch.orbVisible === "boolean")
          current = { ...current, orbVisible: patch.orbVisible };
        if (typeof patch.shortcut === "string") {
          current = {
            ...current,
            shortcut: patch.shortcut,
            effectiveShortcut: patch.shortcut,
            shortcutError: patch.shortcut === "Control+Alt+K" ? "conflict" : null,
          };
        }
        return { ok: true, settings: current };
      }),
      onCompanionSettingsChanged: () => () => {},
    };
    try {
      const view = render(() => (
        <PreferencesSection
          shown
          inFlightMode="steer"
          busy={false}
          onInFlightMode={async () => true}
          onNote={() => {}}
          notificationsState={createNotificationsSectionState()}
          spaceMuted={false}
          onSpaceMuted={async () => true}
          devicePush={pushController("off")}
        />
      ));
      // Starts hidden behind the Experimental features switch.
      const labToggle = await waitFor(() => {
        const input = view.container.querySelector<HTMLInputElement>(
          'input[name="lab_desktop_companion"]',
        );
        if (!input) throw new Error("missing desktop companion lab toggle");
        return input;
      });
      expect(labToggle.checked).toBe(false);
      expect(view.container.querySelector('[data-preferences-anchor="companion"]')).toBeNull();

      // Turning the Lab on persists enabled: true and reveals the companion settings group.
      fireEvent.click(labToggle);
      await waitFor(() => expect(saved).toContainEqual({ enabled: true }));
      await waitFor(() =>
        expect(
          view.container.querySelector('[data-preferences-anchor="companion"]'),
        ).not.toBeNull(),
      );

      const orbToggle = view.container.querySelector<HTMLInputElement>(
        'input[name="companion_orb"]',
      );
      if (!orbToggle) throw new Error("missing companion orb toggle");
      fireEvent.click(orbToggle);
      await waitFor(() => expect(saved).toContainEqual({ orbVisible: false }));

      const changeBtn = Array.from(view.container.querySelectorAll("button")).find(
        (b) => b.textContent?.trim() === "Change",
      );
      if (!changeBtn) throw new Error("missing Change shortcut button");
      await waitFor(() => expect(changeBtn.disabled).toBe(false));
      fireEvent.click(changeBtn);
      await waitFor(() => expect(view.container.textContent).toContain("Press keys…"));
      fireEvent.keyDown(window, { key: "k", code: "KeyK", ctrlKey: true, altKey: true });
      await waitFor(() => expect(saved).toContainEqual({ shortcut: "Control+Alt+K" }));
      await waitFor(() =>
        expect(view.container.textContent).toContain("already used by another app"),
      );

      // Turning the Lab back off hides the detail group and keeps the switch mounted.
      fireEvent.click(labToggle);
      await waitFor(() => expect(saved).toContainEqual({ enabled: false }));
      await waitFor(() =>
        expect(view.container.querySelector('[data-preferences-anchor="companion"]')).toBeNull(),
      );
      expect(view.container.querySelector('input[name="lab_desktop_companion"]')).toBe(labToggle);
    } finally {
      if (previousDesktop === undefined) delete window.nehaDesktop;
      else window.nehaDesktop = previousDesktop;
    }
  });

  it("shows a save error without remounting when toggling the desktop companion Lab fails", async () => {
    const previousDesktop = window.nehaDesktop;
    window.nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn(async () => "This computer"),
      hostedRoot: vi.fn(async () => null),
      openYourSpaces: vi.fn(async () => ({ ok: true })),
      onSpaceAttention: () => () => {},
      getPreferences: vi.fn(async () => null),
      getCompanionSettings: vi.fn(async () => ({
        supported: true,
        enabled: false,
        orbVisible: true,
        shortcut: null,
        defaultShortcut: "Alt+Space",
        effectiveShortcut: "Alt+Space",
        shortcutRegistered: false,
        shortcutError: null,
      })),
      setCompanionSettings: vi.fn(async () => ({ ok: false })),
      onCompanionSettingsChanged: () => () => {},
    };
    try {
      const view = render(() => (
        <PreferencesSection
          shown
          inFlightMode="steer"
          busy={false}
          onInFlightMode={async () => true}
          onNote={() => {}}
          notificationsState={createNotificationsSectionState()}
          spaceMuted={false}
          onSpaceMuted={async () => true}
          devicePush={pushController("off")}
        />
      ));
      const labToggle = await waitFor(() => {
        const input = view.container.querySelector<HTMLInputElement>(
          'input[name="lab_desktop_companion"]',
        );
        if (!input) throw new Error("missing desktop companion lab toggle");
        return input;
      });
      fireEvent.click(labToggle);
      await waitFor(() =>
        expect(view.container.textContent).toContain("Could not save this setting"),
      );
      expect(labToggle.checked).toBe(false);
      expect(view.container.querySelector('input[name="lab_desktop_companion"]')).toBe(labToggle);
    } finally {
      if (previousDesktop === undefined) delete window.nehaDesktop;
      else window.nehaDesktop = previousDesktop;
    }
  });

  it("offers a lossless reload action and reports offline failure inline", async () => {
    const reload = vi.fn<() => Promise<boolean>>().mockResolvedValueOnce(false);
    const view = renderSection({ onReloadApp: reload });

    const group = view.container.querySelector<HTMLElement>('[data-preferences-anchor="reload"]');
    expect(group?.textContent).toContain("Reload app");
    expect(group?.textContent).toContain("Clears local cache and resyncs data.");

    const button = within(group!).getByRole("button", { name: "Reload" });
    fireEvent.click(button);
    await waitFor(() => {
      expect(reload).toHaveBeenCalledTimes(1);
      expect(group?.textContent).toContain("The reload did not finish. Try again.");
    });
  });
});
