import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands } from "@/shared/api";
import {
  createPresenceReporter,
  DESKTOP_BLUR_DEBOUNCE_MS,
  DESKTOP_BLUR_GRACE_MS,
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

function makeTouchClient(): void {
  Object.defineProperty(navigator, "maxTouchPoints", { configurable: true, value: 5 });
  vi.stubGlobal(
    "matchMedia",
    vi.fn(() => ({ matches: false })),
  );
}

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

  it("downgrades after a two-second blur, stops renewing, then releases after the grace", async () => {
    const { command, reporter: lease } = harness();
    lease.start();
    command.mockClear();

    window.dispatchEvent(new Event("blur"));
    await vi.advanceTimersByTimeAsync(DESKTOP_BLUR_DEBOUNCE_MS - 1);
    expect(command).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: null,
    });

    command.mockClear();
    // The unfocused lease is sent once and never renewed.
    await vi.advanceTimersByTimeAsync(PRESENCE_RENEW_MS);
    expect(command).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(DESKTOP_BLUR_GRACE_MS - PRESENCE_RENEW_MS - 1);
    expect(command).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: false,
      conversation: null,
    });
  });

  it("returns to the viewing lease when the window regains focus inside the grace", async () => {
    const { command, reporter: lease } = harness();
    lease.start();
    window.dispatchEvent(new Event("blur"));
    await vi.advanceTimersByTimeAsync(DESKTOP_BLUR_DEBOUNCE_MS);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: null,
    });

    command.mockClear();
    window.dispatchEvent(new Event("focus"));
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "h1",
    });

    // The cancelled release never fires and renewals resume.
    command.mockClear();
    await vi.advanceTimersByTimeAsync(DESKTOP_BLUR_GRACE_MS);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "h1",
    });
  });

  it("treats a hidden tab like a blur and resumes when it becomes visible again", async () => {
    const { command, reporter: lease } = harness();
    lease.start();
    command.mockClear();
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    document.dispatchEvent(new Event("visibilitychange"));

    await vi.advanceTimersByTimeAsync(DESKTOP_BLUR_DEBOUNCE_MS);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: null,
    });

    command.mockClear();
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    document.dispatchEvent(new Event("visibilitychange"));
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "h1",
    });
  });

  it("releases after the idle window expires on a renewal tick", async () => {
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
});

describe("the touch Active lease", () => {
  it("reports while the page is visible without reading desktop focus", async () => {
    makeTouchClient();
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    const { command, reporter: lease } = harness();
    lease.start();
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "h1",
    });

    await vi.advanceTimersByTimeAsync(PRESENCE_RENEW_MS);
    expect(command).toHaveBeenCalledTimes(2);

    // A blur alone never releases a touch client.
    window.dispatchEvent(new Event("blur"));
    await vi.advanceTimersByTimeAsync(PRESENCE_RENEW_MS);
    expect(command).toHaveBeenCalledTimes(3);
  });

  it("releases immediately when the page hides, with no grace timer", async () => {
    makeTouchClient();
    const { command, reporter: lease } = harness();
    lease.start();
    await vi.advanceTimersByTimeAsync(0);
    command.mockClear();

    vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    document.dispatchEvent(new Event("visibilitychange"));
    // No timer has to run: the release is sent as the visibility changes.
    await vi.advanceTimersByTimeAsync(0);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: false,
      conversation: null,
    });
    expect(command).toHaveBeenCalledTimes(1);
  });

  it("releases immediately on pagehide", async () => {
    makeTouchClient();
    const { command, reporter: lease } = harness();
    lease.start();
    await vi.advanceTimersByTimeAsync(0);
    command.mockClear();

    window.dispatchEvent(new Event("pagehide"));
    await vi.advanceTimersByTimeAsync(0);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: false,
      conversation: null,
    });
  });

  it("resumes viewing when the page becomes visible again", async () => {
    makeTouchClient();
    const { command, reporter: lease } = harness();
    lease.start();
    await vi.advanceTimersByTimeAsync(0);
    command.mockClear();
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    document.dispatchEvent(new Event("visibilitychange"));
    await vi.advanceTimersByTimeAsync(0);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: false,
      conversation: null,
    });

    command.mockClear();
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    document.dispatchEvent(new Event("visibilitychange"));
    await vi.advanceTimersByTimeAsync(0);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "h1",
    });
  });

  it("releases after the idle window expires", async () => {
    makeTouchClient();
    const { command, reporter: lease } = harness();
    lease.start();
    command.mockClear();

    await vi.advanceTimersByTimeAsync(PRESENCE_IDLE_MS + PRESENCE_RENEW_MS);
    expect(command).toHaveBeenLastCalledWith("presence_report", {
      active: false,
      conversation: null,
    });
  });

  it("sends thread in presence_report only when the Space advertises read_state_v1", () => {
    const legacyCommand = vi.fn(async () => ({}));
    const legacyCommands = {
      command: legacyCommand,
      supportsReadState: () => false,
    } as unknown as Commands;
    const legacy = createPresenceReporter({
      commands: legacyCommands,
      activeId: () => "g1",
      activeThread: () => "t1",
    });
    legacy.start();
    expect(legacyCommand).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "g1",
    });
    legacy.stop();

    const modernCommand = vi.fn(async () => ({}));
    const modernCommands = {
      command: modernCommand,
      supportsReadState: () => true,
    } as unknown as Commands;
    reporter = createPresenceReporter({
      commands: modernCommands,
      activeId: () => "g1",
      activeThread: () => "t1",
    });
    reporter.start();
    expect(modernCommand).toHaveBeenLastCalledWith("presence_report", {
      active: true,
      conversation: "g1",
      thread: "t1",
    });
  });
});
