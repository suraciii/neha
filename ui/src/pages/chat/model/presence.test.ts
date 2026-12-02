import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands } from "@/shared/api";
import {
  createPresenceReporter,
  PRESENCE_GRACE_MS,
  PRESENCE_IDLE_MS,
  PRESENCE_RENEW_MS,
} from "./presence";

let reporter: ReturnType<typeof createPresenceReporter> | null = null;

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(document, "hasFocus").mockReturnValue(true);
  vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
  Object.defineProperty(navigator, "maxTouchPoints", { configurable: true, value: 0 });
});

afterEach(() => {
  reporter?.stop();
  reporter = null;
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function harness(conversation: string | null = "h1") {
  let current = conversation;
  const command = vi.fn(async () => ({}));
  const commands = { command } as unknown as Commands;
  reporter = createPresenceReporter({ commands, activeId: () => current });
  return {
    command,
    reporter,
    conversation: (next: string | null) => {
      current = next;
    },
  };
}

describe("the desktop Active lease", () => {
  it("renews every minute and reports a Conversation switch immediately", async () => {
    const { command, reporter: lease, conversation } = harness();
    lease.start();
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "h1",
    });

    await vi.advanceTimersByTimeAsync(PRESENCE_RENEW_MS - 1);
    expect(command).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(command).toHaveBeenCalledTimes(2);

    conversation("g1");
    await lease.report();
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "g1",
    });
  });

  it("reports activity without a Conversation while another surface covers the Chat", () => {
    const { command, reporter: lease } = harness(null);
    lease.start();
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: null,
    });
  });

  it("coalesces repeated input until the next renewal", async () => {
    const { command, reporter: lease } = harness();
    lease.start();
    expect(command).toHaveBeenCalledTimes(1);

    for (let index = 0; index < 50; index += 1) window.dispatchEvent(new Event("wheel"));
    expect(command).toHaveBeenCalledTimes(1);

    await vi.advanceTimersByTimeAsync(PRESENCE_RENEW_MS);
    expect(command).toHaveBeenCalledTimes(2);
  });

  it("releases after the window stays hidden beyond the grace period", async () => {
    const { command, reporter: lease } = harness();
    lease.start();
    command.mockClear();
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    document.dispatchEvent(new Event("visibilitychange"));

    await vi.advanceTimersByTimeAsync(PRESENCE_GRACE_MS - 1);
    expect(command).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: false,
      conversation: null,
    });
  });

  it("releases after the window stays blurred beyond the grace period", async () => {
    const { command, reporter: lease } = harness();
    lease.start();
    command.mockClear();
    window.dispatchEvent(new Event("blur"));

    await vi.advanceTimersByTimeAsync(PRESENCE_GRACE_MS);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: false,
      conversation: null,
    });
  });

  it("stops renewing after recent interaction expires", async () => {
    const { command, reporter: lease } = harness();
    lease.start();
    command.mockClear();

    await vi.advanceTimersByTimeAsync(PRESENCE_IDLE_MS + PRESENCE_RENEW_MS);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: false,
      conversation: null,
    });

    window.dispatchEvent(new Event("pointerdown"));
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "h1",
    });
  });

  it("does not extend activity when the wall clock moves backward", async () => {
    const { command, reporter: lease } = harness();
    lease.start();
    command.mockClear();
    vi.setSystemTime(0);

    await vi.advanceTimersByTimeAsync(PRESENCE_IDLE_MS + PRESENCE_RENEW_MS);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: false,
      conversation: null,
    });
  });

  it("renews immediately after the command connection returns", async () => {
    const { command, reporter: lease } = harness();
    lease.start();
    command.mockClear();
    lease.connectionChanged(false);
    await vi.advanceTimersByTimeAsync(PRESENCE_RENEW_MS);
    expect(command).not.toHaveBeenCalled();

    lease.connectionChanged(true);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "h1",
    });
  });

  it("does not report on a touch-only client", async () => {
    Object.defineProperty(navigator, "maxTouchPoints", { configurable: true, value: 5 });
    vi.stubGlobal(
      "matchMedia",
      vi.fn(() => ({ matches: false })),
    );
    const { command, reporter: lease } = harness();
    lease.start();

    await vi.advanceTimersByTimeAsync(PRESENCE_RENEW_MS * 2);
    expect(command).not.toHaveBeenCalled();
  });
});
