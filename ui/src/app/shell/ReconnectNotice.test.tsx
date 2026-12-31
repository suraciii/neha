// A brief disconnect stays silent; only a connection that stays down for
// three seconds shows the notice, and the notice never takes the User's focus.
// A device that is explicitly offline says so at once and offers no retry;
// an online connection that stays down offers one after fifteen seconds.
import { cleanup, fireEvent, render, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createConnectionUncertainty } from "@/shared/lib/browser";
import ReconnectNotice from "./ReconnectNotice";

type Connection = {
  connected: boolean;
  listeners: Set<(connected: boolean) => void>;
  addConnectionListener(listener: (connected: boolean) => void): () => void;
  isConnected(): boolean;
  set(connected: boolean): void;
  reconnectNow: Mock;
};

// The little of Commands the notice reads, driven by the test.
function connection(connected = true): Connection {
  const listeners = new Set<(connected: boolean) => void>();
  const state: Connection = {
    connected,
    listeners,
    addConnectionListener(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    isConnected: () => state.connected,
    set(next) {
      state.connected = next;
      for (const listener of [...listeners]) listener(next);
    },
    reconnectNow: vi.fn(),
  };
  return state;
}

function notice(commands: Connection, onRetry?: () => void) {
  return render(() => (
    <ReconnectNotice commands={commands as unknown as Commands} onRetry={onRetry} />
  ));
}

function pill(container: HTMLElement): HTMLElement | null {
  const label = within(container).queryByText(t("connection.reconnecting"));
  return label?.parentElement ?? null;
}

function shown(container: HTMLElement): boolean {
  return pill(container) !== null;
}

function offlineNotice(container: HTMLElement): HTMLElement | null {
  return within(container).queryByText(t("connection.offline"));
}

function retryButton(container: HTMLElement): HTMLButtonElement | null {
  return within(container).queryByRole("button", { name: t("boot.retry") });
}

function mustPill(container: HTMLElement): HTMLElement {
  const element = pill(container);
  if (!element) throw new Error("no reconnect pill");
  return element;
}

function mustRetry(container: HTMLElement): HTMLButtonElement {
  const button = retryButton(container);
  if (!button) throw new Error("no retry button");
  return button;
}

const originalOnLine = Object.getOwnPropertyDescriptor(navigator, "onLine");

function setOnline(online: boolean): void {
  Object.defineProperty(navigator, "onLine", {
    configurable: true,
    get: () => online,
  });
}

beforeEach(() => {
  setOnline(true);
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  if (originalOnLine) Object.defineProperty(navigator, "onLine", originalOnLine);
  else Reflect.deleteProperty(navigator, "onLine");
});

describe("the reconnect notice", () => {
  it("stays quiet through a brief disconnect and shows only after three seconds", () => {
    vi.useFakeTimers();
    const commands = connection();
    const { container } = notice(commands);

    commands.set(false);
    vi.advanceTimersByTime(2_999);
    flush();
    expect(shown(container)).toBe(false);

    vi.advanceTimersByTime(1);
    flush();
    expect(shown(container)).toBe(true);
  });

  it("hides as soon as the connection comes back", () => {
    vi.useFakeTimers();
    const commands = connection();
    const { container } = notice(commands);

    commands.set(false);
    vi.advanceTimersByTime(3_000);
    flush();
    expect(shown(container)).toBe(true);

    commands.set(true);
    flush();
    expect(shown(container)).toBe(false);
  });

  it("cancels the pending notice on an early reconnect and clears its slot on unmount", () => {
    vi.useFakeTimers();
    const commands = connection();
    const { container, unmount } = notice(commands);

    commands.set(false);
    vi.advanceTimersByTime(2_999);
    commands.set(true);
    flush();
    // The half-elapsed timer must not surface a notice after the reconnect.
    vi.advanceTimersByTime(5_000);
    flush();
    expect(shown(container)).toBe(false);

    // The mounted notice owns its connection listener; leaving removes it.
    expect(commands.listeners.size).toBe(1);
    unmount();
    expect(commands.listeners.size).toBe(0);
  });

  it("never takes the focus the User is using", () => {
    vi.useFakeTimers();
    const commands = connection();
    const { container } = render(() => (
      <>
        <button type="button">Send</button>
        <ReconnectNotice commands={commands as unknown as Commands} />
      </>
    ));
    const button = container.querySelector("button");
    if (!button) throw new Error("no button to focus");
    button.focus();

    commands.set(false);
    vi.advanceTimersByTime(3_000);
    flush();

    expect(shown(container)).toBe(true);
    expect(document.activeElement).toBe(button);

    // Even when the retry action appears, the focus stays where the User left it.
    vi.advanceTimersByTime(12_000);
    flush();
    expect(retryButton(container)).not.toBeNull();
    expect(document.activeElement).toBe(button);
  });

  it("waits three seconds when mounted while already disconnected and hides on reconnect", () => {
    vi.useFakeTimers();
    const commands = connection(false);
    const { container } = notice(commands);

    vi.advanceTimersByTime(2_999);
    flush();
    expect(shown(container)).toBe(false);

    vi.advanceTimersByTime(1);
    flush();
    expect(shown(container)).toBe(true);
    expect(container.querySelector('[role="status"][aria-live="polite"]')).not.toBeNull();
    expect(retryButton(container)).toBeNull();

    // The action is measured from the disconnect, not from the pill appearing.
    vi.advanceTimersByTime(11_999);
    flush();
    expect(retryButton(container)).toBeNull();
    vi.advanceTimersByTime(1);
    flush();
    expect(retryButton(container)).not.toBeNull();

    commands.set(true);
    flush();
    expect(shown(container)).toBe(false);
  });

  it("shows the offline notice immediately when mounted offline, with no retry", () => {
    vi.useFakeTimers();
    setOnline(false);
    const commands = connection();
    const { container } = notice(commands);

    const offline = offlineNotice(container);
    expect(offline).not.toBeNull();
    expect(offline?.textContent).toBe(t("connection.offline"));
    expect(offline?.classList.contains("reconnect-notice")).toBe(true);
    expect(offline?.classList.contains("reconnect-notice--offline")).toBe(true);
    expect(shown(container)).toBe(false);
    expect(retryButton(container)).toBeNull();

    vi.advanceTimersByTime(20_000);
    flush();
    expect(offlineNotice(container)).not.toBeNull();
    expect(shown(container)).toBe(false);
    expect(retryButton(container)).toBeNull();
  });

  it("replaces the pill with the offline notice and restarts the flow from the online moment", () => {
    vi.useFakeTimers();
    const commands = connection();
    const { container } = notice(commands);

    commands.set(false);
    vi.advanceTimersByTime(3_000);
    flush();
    expect(shown(container)).toBe(true);

    window.dispatchEvent(new Event("offline"));
    flush();
    expect(offlineNotice(container)).not.toBeNull();
    expect(shown(container)).toBe(false);
    expect(retryButton(container)).toBeNull();

    // Time spent offline does not count toward the retry action.
    vi.advanceTimersByTime(20_000);
    flush();
    expect(offlineNotice(container)).not.toBeNull();
    expect(shown(container)).toBe(false);
    expect(retryButton(container)).toBeNull();

    setOnline(true);
    window.dispatchEvent(new Event("online"));
    flush();
    expect(offlineNotice(container)).toBeNull();
    expect(shown(container)).toBe(false);

    vi.advanceTimersByTime(2_999);
    flush();
    expect(shown(container)).toBe(false);
    vi.advanceTimersByTime(1);
    flush();
    expect(shown(container)).toBe(true);
    expect(retryButton(container)).toBeNull();

    vi.advanceTimersByTime(11_999);
    flush();
    expect(retryButton(container)).toBeNull();
    vi.advanceTimersByTime(1);
    flush();
    expect(retryButton(container)).not.toBeNull();
  });

  it("hides the offline notice on online when the connection is already up", () => {
    vi.useFakeTimers();
    const commands = connection();
    const { container } = notice(commands);

    window.dispatchEvent(new Event("offline"));
    flush();
    expect(offlineNotice(container)).not.toBeNull();

    setOnline(true);
    window.dispatchEvent(new Event("online"));
    flush();
    expect(offlineNotice(container)).toBeNull();
    expect(shown(container)).toBe(false);
    expect(retryButton(container)).toBeNull();

    vi.advanceTimersByTime(20_000);
    flush();
    expect(offlineNotice(container)).toBeNull();
    expect(shown(container)).toBe(false);
    expect(retryButton(container)).toBeNull();
  });

  it("does not restart the reconnect flow on a redundant online event while already online", () => {
    vi.useFakeTimers();
    const commands = connection();
    const { container } = notice(commands);

    commands.set(false);
    vi.advanceTimersByTime(15_000);
    flush();
    expect(shown(container)).toBe(true);
    expect(retryButton(container)).not.toBeNull();

    // The device is already online; a browser that dispatches online again
    // must not fold the pill or restart the 3s/15s timers.
    window.dispatchEvent(new Event("online"));
    flush();
    expect(shown(container)).toBe(true);
    expect(retryButton(container)).not.toBeNull();

    vi.advanceTimersByTime(3_000);
    flush();
    expect(shown(container)).toBe(true);
    expect(retryButton(container)).not.toBeNull();
    expect(commands.reconnectNow).not.toHaveBeenCalled();
  });

  it("waits three seconds for the pill and fifteen seconds from the disconnect for the retry action", () => {
    vi.useFakeTimers();
    const commands = connection();
    const { container } = notice(commands);

    commands.set(false);
    vi.advanceTimersByTime(2_999);
    flush();
    expect(shown(container)).toBe(false);

    vi.advanceTimersByTime(1);
    flush();
    const firstPill = mustPill(container);
    expect(firstPill.classList.contains("reconnect-notice")).toBe(true);
    expect(firstPill.classList.contains("reconnect-notice--actionable")).toBe(false);
    expect(retryButton(container)).toBeNull();

    vi.advanceTimersByTime(11_999);
    flush();
    expect(retryButton(container)).toBeNull();

    vi.advanceTimersByTime(1);
    flush();
    const button = mustRetry(container);
    expect(button.type).toBe("button");
    expect(button.classList.contains("reconnect-notice__retry")).toBe(true);
    expect(button.textContent).toBe(t("boot.retry"));
    expect(button.firstElementChild?.classList.contains("reconnect-notice__cta")).toBe(true);
    expect(button.firstElementChild?.textContent).toBe(t("boot.retry"));
    const actionablePill = mustPill(container);
    expect(actionablePill.classList.contains("reconnect-notice--actionable")).toBe(true);
    expect(actionablePill.contains(button)).toBe(true);
  });

  it("invokes retry once from the button, hides the action, and keeps the pill until connected", () => {
    vi.useFakeTimers();
    const commands = connection();
    const onRetry = vi.fn();
    const { container } = notice(commands, onRetry);

    commands.set(false);
    vi.advanceTimersByTime(15_000);
    flush();
    const button = mustRetry(container);

    fireEvent.click(button);
    flush();
    expect(commands.reconnectNow).toHaveBeenCalledTimes(1);
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(retryButton(container)).toBeNull();
    const currentPill = mustPill(container);
    expect(currentPill.classList.contains("reconnect-notice--actionable")).toBe(false);
    expect(currentPill.textContent).toBe(t("connection.reconnecting"));

    // Repeated triggers while the attempt is in progress merge into the first.
    fireEvent.click(currentPill);
    fireEvent.click(button);
    flush();
    expect(commands.reconnectNow).toHaveBeenCalledTimes(1);
    expect(onRetry).toHaveBeenCalledTimes(1);

    commands.set(true);
    flush();
    expect(shown(container)).toBe(false);

    vi.advanceTimersByTime(6_000);
    flush();
    expect(shown(container)).toBe(false);
    expect(retryButton(container)).toBeNull();
  });

  it("invokes retry once when the actionable pill itself is clicked", () => {
    vi.useFakeTimers();
    const commands = connection();
    const onRetry = vi.fn();
    const { container } = notice(commands, onRetry);

    commands.set(false);
    vi.advanceTimersByTime(15_000);
    flush();
    const actionablePill = mustPill(container);

    fireEvent.click(actionablePill);
    flush();
    expect(commands.reconnectNow).toHaveBeenCalledTimes(1);
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(retryButton(container)).toBeNull();
    expect(shown(container)).toBe(true);
    expect(actionablePill.classList.contains("reconnect-notice--actionable")).toBe(false);
  });

  it("restores the retry action when the retry reports the connection is still down", () => {
    vi.useFakeTimers();
    const commands = connection();
    const onRetry = vi.fn();
    const { container } = notice(commands, onRetry);

    commands.set(false);
    vi.advanceTimersByTime(15_000);
    flush();
    fireEvent.click(mustRetry(container));
    flush();
    expect(retryButton(container)).toBeNull();

    commands.set(false);
    flush();
    expect(mustPill(container).classList.contains("reconnect-notice--actionable")).toBe(true);
    expect(retryButton(container)).not.toBeNull();
    expect(commands.reconnectNow).toHaveBeenCalledTimes(1);
    expect(onRetry).toHaveBeenCalledTimes(1);

    // The fallback timer from the failed attempt was cleared with the restore.
    vi.advanceTimersByTime(6_000);
    flush();
    expect(retryButton(container)).not.toBeNull();
    expect(commands.reconnectNow).toHaveBeenCalledTimes(1);
  });

  it("restores the retry action after the fallback window when no state arrives", () => {
    vi.useFakeTimers();
    const commands = connection();
    const { container } = notice(commands);

    commands.set(false);
    vi.advanceTimersByTime(15_000);
    flush();
    fireEvent.click(mustRetry(container));
    flush();
    expect(retryButton(container)).toBeNull();

    vi.advanceTimersByTime(5_999);
    flush();
    expect(retryButton(container)).toBeNull();

    vi.advanceTimersByTime(1);
    flush();
    expect(mustPill(container).classList.contains("reconnect-notice--actionable")).toBe(true);
    expect(retryButton(container)).not.toBeNull();
    expect(commands.reconnectNow).toHaveBeenCalledTimes(1);
  });

  it("removes the pill when the connection recovers during a retry", () => {
    vi.useFakeTimers();
    const commands = connection();
    const onRetry = vi.fn();
    const { container } = notice(commands, onRetry);

    commands.set(false);
    vi.advanceTimersByTime(15_000);
    flush();
    fireEvent.click(mustRetry(container));
    flush();

    vi.advanceTimersByTime(1_000);
    commands.set(true);
    flush();
    expect(shown(container)).toBe(false);
    expect(retryButton(container)).toBeNull();

    vi.advanceTimersByTime(6_000);
    flush();
    expect(shown(container)).toBe(false);
    expect(retryButton(container)).toBeNull();
    expect(commands.reconnectNow).toHaveBeenCalledTimes(1);
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it("reuses a shared ConnectionUncertainty without adding duplicate listeners or disposing it", () => {
    vi.useFakeTimers();
    const commands = connection();
    const shared = createConnectionUncertainty(commands as unknown as Commands);
    try {
      expect(commands.listeners.size).toBe(1);
      const { container, unmount } = render(() => (
        <ReconnectNotice commands={commands as unknown as Commands} connection={shared} />
      ));
      // Still exactly one connection listener on commands.
      expect(commands.listeners.size).toBe(1);

      commands.set(false);
      vi.advanceTimersByTime(3_000);
      flush();
      expect(shown(container)).toBe(true);
      expect(shared.uncertain()).toBe(true);

      // Unmounting the notice leaves the shared instance alive for other consumers.
      unmount();
      expect(commands.listeners.size).toBe(1);
      commands.set(true);
      flush();
      expect(shared.uncertain()).toBe(false);
    } finally {
      shared.dispose();
    }
    expect(commands.listeners.size).toBe(0);
  });
});
