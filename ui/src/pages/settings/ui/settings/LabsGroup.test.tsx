import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { LabFlagView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { LabCopyEntry } from "@/shared/lib/flags";
import LabsGroup from "./LabsGroup";

const TEST_COPY: Readonly<Record<string, LabCopyEntry>> = {
  test_user_lab: {
    title: "settings.labs.title",
    description: "settings.labs.personal.note",
  },
  test_space_lab: {
    title: "settings.section.space-labs",
    description: "settings.labs.space.note",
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
        status="ready"
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
      />
    ));
    expect(unknownOnly.container.textContent).toBe("");
    expect(unknownOnly.container.innerHTML).not.toContain("secret_unknown_key");
    unknownOnly.unmount();

    // Production empty copy map stays completely invisible even on transient read errors.
    const emptyProdError = render(() => (
      <LabsGroup
        title="Experimental features"
        labs={[]}
        status="error"
        busy={false}
        soloLocal={false}
        memberCount={1}
        copyMap={{}}
      />
    ));
    expect(emptyProdError.container.textContent).toBe("");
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
        status="ready"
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
        status="ready"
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
        status="ready"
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
      "Turning this off disables it for every Member in this Space.",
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
        status="ready"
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

  it("renders read-only badges for non-admin Members and locked-off explanations by deployment posture", () => {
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
        status="ready"
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
        onSetLab={vi.fn(async () => true)}
      />
    ));
    expect(memberView.container.querySelector('input[role="switch"]')).toBeNull();
    expect(memberView.container.querySelector(".badge")?.textContent).toBe("On");
    expect(memberView.container.textContent).toContain(
      "Only the Space Owner and Admins can change these.",
    );
    memberView.unmount();

    const localLocked = render(() => (
      <LabsGroup
        labs={[makeLab({ locked_off: true })]}
        status="ready"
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
    expect(localLocked.container.textContent).toContain("Disabled by local configuration.");
    localLocked.unmount();

    const hostedLocked = render(() => (
      <LabsGroup
        labs={[makeLab({ locked_off: true })]}
        status="ready"
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
        onSetLab={vi.fn(async () => true)}
      />
    ));
    expect(hostedLocked.container.textContent).toContain("Disabled by deployment policy.");
  });

  it("rolls back the switch and shows an inline error banner on save failure, and retries read errors", async () => {
    const onSetLab = vi.fn(async () => false);
    const onRetry = vi.fn(async () => {});
    const view = render(() => (
      <LabsGroup
        labs={[makeLab({ enabled: false })]}
        status="error"
        busy={false}
        soloLocal={false}
        memberCount={2}
        copyMap={TEST_COPY}
        onSetLab={onSetLab}
        onRetry={onRetry}
      />
    ));

    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="lab_test_user_lab"]',
    )!;
    fireEvent.click(input);
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Could not save this setting. Please try again.",
      ),
    );
    expect(input.checked).toBe(false);

    const retry = Array.from(view.container.querySelectorAll("button")).find(
      (btn) => btn.textContent?.trim() === "Try again",
    );
    expect(retry).toBeTruthy();
    fireEvent.click(retry!);
    expect(onRetry).toHaveBeenCalledOnce();
  });
});
