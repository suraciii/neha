// A brief disconnect stays silent; only a connection that stays down for
// three seconds shows the notice, and the notice never takes the User's focus.
import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Commands } from "@/shared/api";
import ReconnectNotice from "./ReconnectNotice";

type Connection = {
  connected: boolean;
  onConnectionState: ((connected: boolean) => void) | null;
  isConnected(): boolean;
  set(connected: boolean): void;
};

// The little of Commands the notice reads, driven by the test.
function connection(connected = true): Connection {
  const state: Connection = {
    connected,
    onConnectionState: null,
    isConnected: () => state.connected,
    set(next) {
      state.connected = next;
      state.onConnectionState?.(next);
    },
  };
  return state;
}

function notice(commands: Connection) {
  return render(() => <ReconnectNotice commands={commands as unknown as Commands} />);
}

function shown(container: HTMLElement): boolean {
  return container.querySelector(".reconnect-notice") !== null;
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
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

    // The mounted notice owns the connection slot; leaving hands it back.
    expect(commands.onConnectionState).not.toBeNull();
    unmount();
    expect(commands.onConnectionState).toBeNull();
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

    commands.set(true);
    flush();
    expect(shown(container)).toBe(false);
  });
});
