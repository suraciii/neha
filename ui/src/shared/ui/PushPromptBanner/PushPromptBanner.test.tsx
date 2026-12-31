import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import type { DevicePushSettingController, DevicePushState } from "@/shared/lib/browser";
import PushPromptBanner from "./PushPromptBanner";

function pushController(initial: DevicePushState = "off") {
  const [state, setState] = createSignal<DevicePushState>(initial);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const enable = vi.fn(async () => {
    setState("on");
  });
  const controller: DevicePushSettingController = {
    state,
    busy,
    error,
    permission: () => "default",
    initialise: vi.fn(async () => {}),
    recheck: vi.fn(async () => state()),
    enable,
    turnOff: vi.fn(async () => {}),
    retry: vi.fn(),
    reset: vi.fn(),
  };
  return { controller, enable, setBusy, setError };
}

function renderBanner(
  options: {
    controller?: DevicePushSettingController;
    title?: string;
    hint?: string;
    enableLabel?: string;
    enablingLabel?: string;
    dismissLabel?: string;
    onDismiss?: () => void;
    onEnableAttempt?: () => void;
    wide?: boolean;
  } = {},
) {
  const controller = options.controller ?? pushController().controller;
  return render(() => (
    <PushPromptBanner
      controller={controller}
      title={options.title ?? "Turn on notifications on this device"}
      hint={options.hint ?? "Get a notice when a Bot finishes work or waits for your approval."}
      enableLabel={options.enableLabel ?? "Enable notifications"}
      enablingLabel={options.enablingLabel ?? "Enabling…"}
      dismissLabel={options.dismissLabel ?? "Dismiss"}
      onDismiss={options.onDismiss ?? (() => {})}
      onEnableAttempt={options.onEnableAttempt}
      wide={options.wide}
    />
  ));
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("PushPromptBanner", () => {
  it("keeps the quiet status card, labelled controls, and no native titles", () => {
    const { controller, enable } = pushController();
    const onDismiss = vi.fn();
    const onEnableAttempt = vi.fn();
    const view = renderBanner({ controller, onDismiss, onEnableAttempt });

    const root = view.getByRole("status");
    expect(root.classList.contains("connect-hint")).toBe(true);
    expect(root.textContent).toContain("Turn on notifications on this device");
    expect(root.textContent).toContain(
      "Get a notice when a Bot finishes work or waits for your approval.",
    );
    const enableButton = view.getByRole("button", { name: "Enable notifications" });
    const dismissButton = view.getByRole("button", { name: "Dismiss" });
    expect(enableButton.hasAttribute("title")).toBe(false);
    expect(dismissButton.hasAttribute("title")).toBe(false);

    fireEvent.click(enableButton);
    expect(onEnableAttempt).toHaveBeenCalledTimes(1);
    expect(enable).toHaveBeenCalledTimes(1);
    expect(Math.min(...onEnableAttempt.mock.invocationCallOrder)).toBeLessThan(
      Math.min(...enable.mock.invocationCallOrder),
    );
    fireEvent.click(dismissButton);
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it("adds the wide modifier only when asked", () => {
    const normal = renderBanner();
    expect(normal.getByRole("status").classList.contains("connect-hint--wide")).toBe(false);
    cleanup();
    const wide = renderBanner({ wide: true });
    expect(wide.getByRole("status").classList.contains("connect-hint--wide")).toBe(true);
  });

  it("shows the busy label and refuses a second press while enabling", () => {
    const { controller, enable, setBusy } = pushController();
    const view = renderBanner({ controller });
    const button = view.getByRole("button", { name: "Enable notifications" });
    flush(() => setBusy(true));

    const busy = view.getByRole("button", { name: "Enabling…" });
    expect((busy as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(busy);
    expect(enable).not.toHaveBeenCalled();
    expect(button.isConnected).toBe(true);
  });

  it("keeps a failure in a persistent inline alert instead of a toast", () => {
    const { controller, setError } = pushController();
    const view = renderBanner({ controller });
    flush(() => setError("The notification setting could not be changed."));

    const alert = view.getByRole("alert");
    expect(alert.textContent).toBe("The notification setting could not be changed.");
    expect(alert.classList.contains("field__error")).toBe(true);
    expect(alert.tagName).toBe("P");

    flush(() => setError(null));
    expect(view.queryByRole("alert")).toBeNull();
  });
});
