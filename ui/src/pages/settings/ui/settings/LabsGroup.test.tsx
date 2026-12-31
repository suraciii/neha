import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { LabFlagView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { LabCopyEntry } from "@/shared/lib/flags";
import LabsGroup from "./LabsGroup";

const TEST_COPY: Readonly<Record<string, LabCopyEntry>> = {
  test_user_lab: {
    title: "settings.labs.voiceRealtime.title",
    description: "settings.labs.voiceRealtime.description",
  },
  test_space_lab: {
    title: "settings.labs.localAppControl.title",
    description: "settings.labs.localAppControl.description",
  },
};

function makeLab(overrides: Partial<LabFlagView> = {}): LabFlagView {
  return {
    key: "test_user_lab",
    scope: "user",
    enabled: false,
    base_enabled: false,
    locked_off: false,
    can_edit: true,
    reason: "default",
    ...overrides,
  };
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
});

describe("LabsGroup", () => {
  it("renders nothing when zero known Labs exist, never leaking raw keys", () => {
    const unknownOnly = render(() => (
      <LabsGroup
        title="Experimental features"
        labs={[makeLab({ key: "secret_unknown_key" })]}
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
      />
    ));
    expect(unknownOnly.container.textContent).toBe("");
    expect(unknownOnly.container.innerHTML).not.toContain("secret_unknown_key");
    unknownOnly.unmount();

    const emptyCopy = render(() => (
      <LabsGroup
        title="Experimental features"
        labs={[]}
        busy={false}
        soloLocal={false}
        memberCount={1}
        copyMap={{}}
      />
    ));
    expect(emptyCopy.container.textContent).toBe("");
  });

  it("toggles User Labs and sends null (anti-tombstone) when disabling a default-off Lab", async () => {
    const [lab, setLab] = createSignal(makeLab({ enabled: false, base_enabled: false }));
    const onSetLab = vi.fn(async (_key: string, next: boolean | null) => {
      setLab((prev) => ({
        ...prev,
        enabled: next ?? prev.base_enabled,
        override_enabled: next ?? undefined,
      }));
      return true;
    });
    const view = render(() => (
      <LabsGroup
        title="Experimental features"
        labs={[lab()]}
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
        onSetLab={onSetLab}
      />
    ));

    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="lab_test_user_lab"]',
    )!;
    expect(input.checked).toBe(false);
    // Opting in sends `true`.
    fireEvent.click(input);
    await waitFor(() => {
      expect(onSetLab).toHaveBeenCalledWith("test_user_lab", true);
      expect(input.disabled).toBe(false);
      expect(input.checked).toBe(true);
    });
    // No redundant Reset button for a default-off Lab (switching off already clears it).
    expect(view.container.textContent).not.toContain("Reset to default");

    // Turning off a default-off Lab sends `null` instead of a `false` tombstone.
    fireEvent.click(input);
    await waitFor(() => {
      expect(onSetLab).toHaveBeenCalledWith("test_user_lab", null);
      expect(input.disabled).toBe(false);
      expect(input.checked).toBe(false);
    });
  });

  it("sends explicit false when opting out of a default-on Lab and offers Reset to default", async () => {
    const [lab, setLab] = createSignal(makeLab({ enabled: true, base_enabled: true }));
    const onSetLab = vi.fn(async (_key: string, next: boolean | null) => {
      setLab((prev) => ({
        ...prev,
        enabled: next ?? prev.base_enabled,
        override_enabled: next ?? undefined,
      }));
      return true;
    });
    const view = render(() => (
      <LabsGroup
        title="Experimental features"
        labs={[lab()]}
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
        onSetLab={onSetLab}
      />
    ));

    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="lab_test_user_lab"]',
    )!;
    fireEvent.click(input);
    const resetBtn = await waitFor(() => {
      expect(onSetLab).toHaveBeenCalledWith("test_user_lab", false);
      const found = Array.from(view.container.querySelectorAll<HTMLButtonElement>("button")).find(
        (btn) => btn.textContent?.trim() === "Reset to default",
      );
      expect(found).toBeTruthy();
      expect(found?.disabled).toBe(false);
      return found!;
    });
    fireEvent.click(resetBtn);
    await waitFor(() => expect(onSetLab).toHaveBeenCalledWith("test_user_lab", null));
  });

  it("requires InlineConfirm when disabling a Space Lab in a multi-member Space, but not in a single-member Space", async () => {
    const onSetLab = vi.fn(async () => true);
    const multi = render(() => (
      <LabsGroup
        labs={[
          makeLab({
            key: "test_space_lab",
            scope: "space",
            enabled: true,
            base_enabled: false,
            override_enabled: true,
          }),
        ]}
        busy={false}
        soloLocal={false}
        memberCount={3}
        copyMap={TEST_COPY}
        onSetLab={onSetLab}
      />
    ));

    const input = multi.container.querySelector<HTMLInputElement>(
      'input[name="lab_test_space_lab"]',
    )!;
    flush(() => fireEvent.click(input));
    // Native thumb stays checked until confirmed; no write sent yet.
    expect(input.checked).toBe(true);
    expect(onSetLab).not.toHaveBeenCalled();
    expect(multi.container.textContent).toContain(
      "Everyone in this Space will lose access to this feature.",
    );

    const confirm = Array.from(multi.container.querySelectorAll("button")).find(
      (btn) => btn.textContent?.trim() === "Turn off for everyone",
    );
    expect(confirm).toBeTruthy();
    fireEvent.click(confirm!);
    await waitFor(() => expect(onSetLab).toHaveBeenCalledWith("test_space_lab", null));
    multi.unmount();

    // Single-member Space toggles directly without multi-member confirmation.
    const onSingleSet = vi.fn(async () => true);
    const single = render(() => (
      <LabsGroup
        labs={[
          makeLab({
            key: "test_space_lab",
            scope: "space",
            enabled: true,
            base_enabled: false,
            override_enabled: true,
          }),
        ]}
        busy={false}
        soloLocal={false}
        memberCount={1}
        copyMap={TEST_COPY}
        onSetLab={onSingleSet}
      />
    ));
    const singleInput = single.container.querySelector<HTMLInputElement>(
      'input[name="lab_test_space_lab"]',
    )!;
    fireEvent.click(singleInput);
    await waitFor(() => expect(onSingleSet).toHaveBeenCalledWith("test_space_lab", null));
    expect(single.container.textContent).not.toContain("Turn off for everyone");
  });

  it("renders read-only status as plain text for non-admin Members and locked-off explanations by posture", () => {
    const memberView = render(() => (
      <LabsGroup
        labs={[
          makeLab({
            key: "test_space_lab",
            scope: "space",
            enabled: true,
            can_edit: false,
          }),
        ]}
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
        onSetLab={vi.fn(async () => true)}
      />
    ));
    expect(memberView.container.querySelector('input[role="switch"]')).toBeNull();
    expect(memberView.container.querySelector('[class~="badge"]')).toBeNull();
    expect(memberView.container.querySelector('[class~="switch-row__text"]')?.textContent).toBe(
      "On",
    );
    expect(memberView.container.textContent).toContain(
      "Only the Space Owner and Admins can change these.",
    );
    memberView.unmount();

    const localLocked = render(() => (
      <LabsGroup
        labs={[
          makeLab({
            locked_off: true,
            base_enabled: true,
            override_enabled: false,
          }),
        ]}
        busy={false}
        soloLocal={true}
        memberCount={1}
        copyMap={TEST_COPY}
        onSetLab={vi.fn(async () => true)}
      />
    ));
    expect(
      localLocked.container.querySelector<HTMLInputElement>('input[name="lab_test_user_lab"]')
        ?.disabled,
    ).toBe(true);
    expect(localLocked.container.textContent).toContain("Disabled in local config.");
    expect(localLocked.container.textContent).not.toContain("Reset to default");
    localLocked.unmount();

    const hostedLocked = render(() => (
      <LabsGroup
        labs={[makeLab({ locked_off: true })]}
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
        onSetLab={vi.fn(async () => true)}
      />
    ));
    expect(hostedLocked.container.textContent).toContain("Disabled on this deployment.");
  });

  it("renders the prerequisite three states and never writes downstream values", async () => {
    const voiceRealtime = (enabled: boolean) =>
      makeLab({
        key: "voice_realtime",
        enabled,
        base_enabled: false,
        override_enabled: enabled ? true : undefined,
      });
    const voiceLiveTalker = (enabled: boolean) =>
      makeLab({
        key: "voice_live_talker",
        enabled,
        base_enabled: false,
        override_enabled: enabled ? true : undefined,
      });

    // 1. Prerequisite off and this Lab off: disabled with the enable-first hint.
    const onSetOff = vi.fn(async () => true);
    const locked = render(() => (
      <LabsGroup
        labs={[voiceRealtime(false), voiceLiveTalker(false)]}
        busy={false}
        soloLocal={false}
        memberCount={1}
        onSetLab={onSetOff}
      />
    ));
    const disabledSwitch = locked.container.querySelector<HTMLInputElement>(
      'input[name="lab_voice_live_talker"]',
    )!;
    expect(disabledSwitch.disabled).toBe(true);
    expect(locked.container.textContent).toContain("Turn on Voice conversation first.");
    fireEvent.click(disabledSwitch);
    expect(onSetOff).not.toHaveBeenCalled();
    locked.unmount();

    // 2. Prerequisite off and this Lab on: still switchable off, with the
    // inactive hint; closing it never clears the prerequisite override.
    const onSetInactive = vi.fn(async () => true);
    const inactive = render(() => (
      <LabsGroup
        labs={[voiceRealtime(false), voiceLiveTalker(true)]}
        busy={false}
        soloLocal={false}
        memberCount={1}
        onSetLab={onSetInactive}
      />
    ));
    const inactiveSwitch = inactive.container.querySelector<HTMLInputElement>(
      'input[name="lab_voice_live_talker"]',
    )!;
    expect(inactiveSwitch.disabled).toBe(false);
    expect(inactive.container.textContent).toContain("Takes effect once Voice conversation is on.");
    fireEvent.click(inactiveSwitch);
    await waitFor(() => expect(onSetInactive).toHaveBeenCalledWith("voice_live_talker", null));
    expect(onSetInactive).toHaveBeenCalledTimes(1);
    inactive.unmount();

    // 3. Prerequisite on: normal switchable state without a prerequisite hint.
    const onSetActive = vi.fn(async () => true);
    const active = render(() => (
      <LabsGroup
        labs={[voiceRealtime(true), voiceLiveTalker(false)]}
        busy={false}
        soloLocal={false}
        memberCount={1}
        onSetLab={onSetActive}
      />
    ));
    const activeSwitch = active.container.querySelector<HTMLInputElement>(
      'input[name="lab_voice_live_talker"]',
    )!;
    expect(activeSwitch.disabled).toBe(false);
    expect(active.container.textContent).not.toContain("Turn on Voice conversation first.");
    expect(active.container.textContent).not.toContain(
      "Takes effect once Voice conversation is on.",
    );
    fireEvent.click(activeSwitch);
    await waitFor(() => expect(onSetActive).toHaveBeenCalledWith("voice_live_talker", true));
  });

  it("rolls back the switch and shows a persistent inline error banner on save failure", async () => {
    const onSetLab = vi.fn(async () => false);
    const view = render(() => (
      <LabsGroup
        labs={[makeLab({ enabled: false })]}
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
        onSetLab={onSetLab}
      />
    ));

    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="lab_test_user_lab"]',
    )!;
    fireEvent.click(input);
    await waitFor(() => expect(view.container.textContent).toContain("Could not save. Try again."));
    expect(input.checked).toBe(false);
    expect(view.getByRole("alert").textContent).toContain("Could not save. Try again.");
  });

  it("disarms a pending Space disable confirmation on permission downgrade and returns focus to the read-only pane", async () => {
    const [lab, setLab] = createSignal(
      makeLab({
        key: "test_space_lab",
        scope: "space",
        enabled: true,
        override_enabled: true,
      }),
    );
    const view = render(() => (
      <section class="settings__pane" tabindex={-1} aria-label="Experimental features">
        <LabsGroup
          labs={[lab()]}
          busy={false}
          soloLocal={false}
          memberCount={2}
          copyMap={TEST_COPY}
          onSetLab={async () => true}
        />
      </section>
    ));
    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="lab_test_space_lab"]',
    )!;
    flush(() => fireEvent.click(input));
    const confirm = await view.findByRole("button", { name: "Turn off for everyone" });
    confirm.focus();
    setLab({ ...lab(), can_edit: false });
    await waitFor(() =>
      expect(view.queryByRole("button", { name: "Turn off for everyone" })).toBeNull(),
    );
    const pane = view.container.querySelector<HTMLElement>('[aria-label="Experimental features"]')!;
    await waitFor(() => expect(document.activeElement).toBe(pane));
  });

  it("disarms a pending Space disable confirmation when the Lab turns off remotely and returns focus to its switch", async () => {
    const [lab, setLab] = createSignal(
      makeLab({
        key: "test_space_lab",
        scope: "space",
        enabled: true,
        override_enabled: true,
      }),
    );
    const view = render(() => (
      <LabsGroup
        labs={[lab()]}
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
        onSetLab={async () => true}
      />
    ));
    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="lab_test_space_lab"]',
    )!;
    flush(() => fireEvent.click(input));
    const confirm = await view.findByRole("button", { name: "Turn off for everyone" });
    confirm.focus();
    setLab({ ...lab(), enabled: false });
    await waitFor(() =>
      expect(view.queryByRole("button", { name: "Turn off for everyone" })).toBeNull(),
    );
    await waitFor(() => expect(document.activeElement).toBe(input));
  });

  it("resolves a prerequisite from the full Lab list across scopes", () => {
    const crossScopeCopy: Readonly<Record<string, LabCopyEntry>> = {
      test_user_lab: {
        title: "settings.labs.voiceRealtime.title",
        description: "settings.labs.voiceRealtime.description",
      },
      test_space_lab: {
        title: "settings.labs.localAppControl.title",
        description: "settings.labs.localAppControl.description",
        requires: "test_user_lab",
      },
    };
    const spaceLab = makeLab({
      key: "test_space_lab",
      scope: "space",
      enabled: false,
    });
    const view = render(() => (
      <LabsGroup
        labs={[spaceLab]}
        allLabs={[makeLab({ key: "test_user_lab", enabled: false }), spaceLab]}
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={crossScopeCopy}
        onSetLab={async () => true}
      />
    ));
    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="lab_test_space_lab"]',
    )!;
    expect(input.disabled).toBe(true);
    expect(view.container.textContent).toContain("Turn on Voice conversation first.");
  });
});
