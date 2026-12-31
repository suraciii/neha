import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { LabFlagView } from "@/shared/api";
import type { CompanionSettings, CompanionSettingsPatch } from "@/shared/desktop";
import { setLocale } from "@/shared/i18n";
import type { CompanionSettingsController } from "./companionSettings";
import LabsSection from "./LabsSection";

function makeLab(overrides: Partial<LabFlagView> = {}): LabFlagView {
  return {
    key: "voice_realtime",
    scope: "user",
    enabled: false,
    base_enabled: false,
    can_edit: true,
    locked_off: false,
    reason: "default",
    ...overrides,
  };
}

function companionController(
  initial: CompanionSettings,
  saveImpl?: (patch: CompanionSettingsPatch) => Promise<{ ok: boolean }>,
) {
  const [settings, setSettings] = createSignal<CompanionSettings | null>(initial);
  const [busy] = createSignal(false);
  const save = vi.fn(
    saveImpl ??
      (async (patch: CompanionSettingsPatch) => {
        const current = settings();
        if (current && typeof patch.enabled === "boolean") {
          setSettings({ ...current, enabled: patch.enabled });
        }
        return { ok: true, settings: settings() ?? undefined };
      }),
  );
  const controller: CompanionSettingsController = {
    desktop: () => true,
    settings,
    ready: () => true,
    busy,
    save,
  };
  return { controller, save };
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("LabsSection", () => {
  it("renders Personal and This Space groups in order with the page note", () => {
    const view = render(() => (
      <LabsSection
        shown
        labs={[
          makeLab({ key: "voice_realtime" }),
          makeLab({ key: "voice_live_talker" }),
          makeLab({ key: "webhook_triggers", scope: "space" }),
          makeLab({ key: "bot_temp_chat_link", scope: "space" }),
        ]}
        status="ready"
        busy={false}
        soloLocal={false}
        memberCount={3}
        onSetLab={async () => true}
      />
    ));
    expect(view.getByText("Preview features that may change or be removed.")).toBeTruthy();
    const personalHeading = view.getByRole("heading", { name: "Personal", level: 3 });
    const personalGroup = personalHeading.parentElement as HTMLElement;
    expect(within(personalGroup).getByText("Only affects you.")).toBeTruthy();
    const spaceHeading = view.getByRole("heading", { name: "This Space", level: 3 });
    const spaceGroup = spaceHeading.parentElement as HTMLElement;
    expect(within(spaceGroup).getByText("Affects everyone here.")).toBeTruthy();
    expect(
      personalHeading.compareDocumentPosition(spaceHeading) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    const switches = Array.from(
      view.container.querySelectorAll<HTMLInputElement>('input[role="switch"]'),
    ).map((input) => input.name);
    expect(switches).toEqual([
      "lab_voice_realtime",
      "lab_voice_live_talker",
      "lab_webhook_triggers",
      "lab_bot_temp_chat_link",
    ]);
  });

  it("omits the Space group note for a single-member Hosted Space and renders only non-empty groups", () => {
    const single = render(() => (
      <LabsSection
        shown
        labs={[makeLab({ key: "webhook_triggers", scope: "space" })]}
        status="ready"
        busy={false}
        soloLocal={false}
        memberCount={1}
        onSetLab={async () => true}
      />
    ));
    expect(single.queryAllByRole("heading", { level: 3 })).toHaveLength(1);
    const singleSpace = single.getByRole("heading", { name: "This Space", level: 3 }).parentElement;
    expect(singleSpace?.textContent).not.toContain("Affects everyone here.");
    expect(singleSpace?.textContent).not.toContain("Applies to this Space.");
    single.unmount();

    const personalOnly = render(() => (
      <LabsSection
        shown
        labs={[makeLab({ key: "voice_realtime" })]}
        status="ready"
        busy={false}
        soloLocal={false}
        memberCount={2}
        onSetLab={async () => true}
      />
    ));
    expect(personalOnly.queryAllByRole("heading", { level: 3 })).toHaveLength(1);
    expect(personalOnly.getByRole("heading", { name: "Personal", level: 3 })).toBeTruthy();
    expect(personalOnly.queryByRole("heading", { name: "This Space", level: 3 })).toBeNull();
  });

  it("merges every visible Lab into one flat list without group headings in a personal Local Space", () => {
    const view = render(() => (
      <LabsSection
        shown
        labs={[
          makeLab({ key: "voice_realtime" }),
          makeLab({ key: "webhook_triggers", scope: "space" }),
        ]}
        status="ready"
        busy={false}
        soloLocal
        memberCount={1}
        onSetLab={async () => true}
      />
    ));
    expect(view.queryAllByRole("heading", { level: 3 })).toHaveLength(0);
    expect(view.getByText("Preview features that may change or be removed.")).toBeTruthy();
    expect(
      Array.from(view.container.querySelectorAll<HTMLInputElement>('input[role="switch"]')).map(
        (input) => input.name,
      ),
    ).toEqual(["lab_voice_realtime", "lab_webhook_triggers"]);
  });

  it("shows one page-level read error below cached rows and retries once", async () => {
    const onRetry = vi.fn(async () => {});
    const view = render(() => (
      <LabsSection
        shown
        labs={[makeLab({ key: "voice_realtime" })]}
        status="error"
        busy={false}
        soloLocal={false}
        memberCount={2}
        onRetry={onRetry}
        onSetLab={async () => true}
      />
    ));
    expect(view.getAllByRole("alert")).toHaveLength(1);
    expect(view.getByText("Could not load experimental features.")).toBeTruthy();
    expect(view.container.querySelector('input[name="lab_voice_realtime"]')).toBeTruthy();
    const banner = view.getByRole("alert");
    const group = view.getByRole("heading", { name: "Personal", level: 3 }).parentElement;
    expect(
      group ? group.compareDocumentPosition(banner) & Node.DOCUMENT_POSITION_FOLLOWING : 0,
    ).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    expect(onRetry).toHaveBeenCalledOnce();
    view.unmount();

    const empty = render(() => (
      <LabsSection
        shown
        labs={[]}
        status="error"
        busy={false}
        soloLocal={false}
        memberCount={1}
        onRetry={onRetry}
      />
    ));
    expect(empty.getAllByRole("alert")).toHaveLength(1);
  });

  it("scrolls to This Space for the legacy space-labs address when a Space group exists", async () => {
    const scrolled: string[] = [];
    const hadScroll = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      configurable: true,
      writable: true,
      value: function scrollIntoView(this: Element) {
        scrolled.push(this.getAttribute("data-labs-anchor") ?? "");
      },
    });
    try {
      const view = render(() => (
        <LabsSection
          shown
          labs={[
            makeLab({ key: "voice_realtime" }),
            makeLab({ key: "webhook_triggers", scope: "space" }),
          ]}
          status="ready"
          busy={false}
          soloLocal={false}
          memberCount={2}
          focusSpace
          onSetLab={async () => true}
        />
      ));
      await waitFor(() => expect(scrolled).toEqual(["space"]));
      view.unmount();

      const solo = render(() => (
        <LabsSection
          shown
          labs={[makeLab({ key: "voice_realtime" })]}
          status="ready"
          busy={false}
          soloLocal
          memberCount={1}
          focusSpace
          onSetLab={async () => true}
        />
      ));
      await Promise.resolve();
      expect(scrolled).toEqual(["space"]);
      solo.unmount();
    } finally {
      if (hadScroll) Object.defineProperty(Element.prototype, "scrollIntoView", hadScroll);
      else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
    }
  });

  it("appends the Desktop companion Lab on a supported desktop shell and saves through the controller", async () => {
    const { controller, save } = companionController({
      supported: true,
      enabled: false,
      orbVisible: true,
      shortcut: null,
      defaultShortcut: "Alt+Space",
      effectiveShortcut: "Alt+Space",
      shortcutRegistered: false,
      shortcutError: null,
    });
    const view = render(() => (
      <LabsSection
        shown
        labs={[makeLab({ key: "voice_realtime" })]}
        status="ready"
        busy={false}
        soloLocal={false}
        memberCount={2}
        companion={controller}
        onSetLab={async () => true}
      />
    ));
    const personalSwitches = Array.from(
      view.container.querySelectorAll<HTMLInputElement>('input[role="switch"]'),
    ).map((input) => input.name);
    expect(personalSwitches).toEqual(["lab_voice_realtime", "lab_desktop_companion"]);
    const toggle = view.container.querySelector<HTMLInputElement>(
      'input[name="lab_desktop_companion"]',
    )!;
    fireEvent.click(toggle);
    await waitFor(() => expect(save).toHaveBeenCalledWith({ enabled: true }));
    await waitFor(() => expect(toggle.checked).toBe(true));
    view.unmount();

    const unsupported = companionController({
      supported: false,
      enabled: false,
      orbVisible: true,
      shortcut: null,
      defaultShortcut: "Alt+Space",
      effectiveShortcut: "Alt+Space",
      shortcutRegistered: false,
      shortcutError: null,
    });
    const hidden = render(() => (
      <LabsSection
        shown
        labs={[makeLab({ key: "voice_realtime" })]}
        status="ready"
        busy={false}
        soloLocal={false}
        memberCount={2}
        companion={unsupported.controller}
        onSetLab={async () => true}
      />
    ));
    expect(hidden.container.querySelector('input[name="lab_desktop_companion"]')).toBeNull();
  });

  it("shows the inline save error when the Desktop companion toggle is refused", async () => {
    const { controller } = companionController(
      {
        supported: true,
        enabled: false,
        orbVisible: true,
        shortcut: null,
        defaultShortcut: "Alt+Space",
        effectiveShortcut: "Alt+Space",
        shortcutRegistered: false,
        shortcutError: null,
      },
      async () => ({ ok: false }),
    );
    const view = render(() => (
      <LabsSection
        shown
        labs={[]}
        status="ready"
        busy={false}
        soloLocal={false}
        memberCount={2}
        companion={controller}
      />
    ));
    const toggle = view.container.querySelector<HTMLInputElement>(
      'input[name="lab_desktop_companion"]',
    )!;
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain("Could not save. Try again."),
    );
    expect(toggle.checked).toBe(false);
  });
});
