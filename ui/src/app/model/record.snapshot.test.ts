import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  type Commands,
  ProtocolError,
  type RecordEvent,
  type SubscriptionHandlers,
} from "@/shared/api";
import { CURSOR_KEY } from "@/shared/lib/browser";
import { createRecordFeed } from "./record";

function snapshotEvents(count: number): RecordEvent[] {
  return Array.from({ length: count }, (_, index) => ({
    seq: String(index + 1),
    kind: "neha.message.added",
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "bot", id: "b1" },
    data: { chat: "h1", message: `m${index + 1}`, text: "hello" },
  })) as unknown as RecordEvent[];
}

function feed(
  apply: (event: RecordEvent) => void,
  applyMuted: (event: RecordEvent) => void = vi.fn(),
) {
  let handlers!: SubscriptionHandlers;
  const record = createRecordFeed({
    commands: {
      subscribe: vi.fn(async (value: SubscriptionHandlers) => {
        handlers = value;
      }),
      supportsAutomations: () => false,
    } as unknown as Commands,
    updateShell: vi.fn(),
    updateChat: vi.fn(),
    applyRecordEvent: apply,
    applyMutedEvent: applyMuted,
    calibrate: vi.fn(async () => {}),
    refreshAfterResume: vi.fn(async () => {}),
    loadMutes: vi.fn(async () => {}),
    startPresence: vi.fn(),
    setAutomationsSupported: vi.fn(),
    markMutesLoaded: vi.fn(),
    orderBots: (bots) => bots,
    seedChats: vi.fn(),
    seedGroups: vi.fn(),
    activeConversation: () => null,
    activeId: () => null,
    isMobile: () => false,
    remember: vi.fn(),
    selectConversation: vi.fn(async () => {}),
  });
  return { record, handlers: () => handlers };
}

function eventAt(seq: string, kind: RecordEvent["kind"] = "neha.message.added"): RecordEvent {
  return {
    seq,
    kind,
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "user", id: "u1" },
    data: { chat: "h1", text: "hello" },
  } as unknown as RecordEvent;
}

beforeEach(() => {
  localStorage.clear();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("snapshot cursor persistence", () => {
  it("writes the cursor once after replaying a 200-event page", async () => {
    const apply = vi.fn();
    const { record, handlers } = feed(apply);
    await record.startFollowing();
    const setItem = vi.spyOn(Storage.prototype, "setItem");

    handlers().onSnapshot?.(snapshotEvents(200), "200", true);

    expect(apply).toHaveBeenCalledTimes(200);
    expect(setItem).toHaveBeenCalledTimes(1);
    expect(localStorage.getItem(CURSOR_KEY)).toBe("200");
  });

  it("keeps the last applied event's cursor when replay throws", async () => {
    let applied = 0;
    const { record, handlers } = feed(() => {
      applied += 1;
      if (applied === 100) throw new Error("replay failed");
    });
    await record.startFollowing();
    const setItem = vi.spyOn(Storage.prototype, "setItem");

    expect(() => handlers().onSnapshot?.(snapshotEvents(200), "200", true)).toThrow(
      "replay failed",
    );

    // The failing event was not applied, so the cursor stays at the one before
    // it rather than skipping it (or the rest of the page) on the next resume.
    expect(setItem).toHaveBeenCalledTimes(1);
    expect(localStorage.getItem(CURSOR_KEY)).toBe("99");
  });

  it("persists an empty resumed page's cursor", async () => {
    const { record, handlers } = feed(vi.fn());
    await record.startFollowing();

    handlers().onSnapshot?.([], "321", true);

    expect(localStorage.getItem(CURSOR_KEY)).toBe("321");
  });

  it("applies an opening snapshot's mute events once and persists its cursor", async () => {
    const apply = vi.fn();
    const applyMuted = vi.fn();
    const { record, handlers } = feed(apply, applyMuted);
    await record.startFollowing();
    const setItem = vi.spyOn(Storage.prototype, "setItem");

    handlers().onSnapshot?.([eventAt("8", "neha.notification.muted")], "9", false);

    expect(applyMuted).toHaveBeenCalledTimes(1);
    expect(apply).not.toHaveBeenCalled();
    expect(setItem).toHaveBeenCalledTimes(1);
    expect(localStorage.getItem(CURSOR_KEY)).toBe("9");
  });

  it("keeps the previous cursor when an opening snapshot fails", async () => {
    localStorage.setItem(CURSOR_KEY, "7");
    const applyMuted = vi.fn(() => {
      throw new Error("mute failed");
    });
    const { record, handlers } = feed(vi.fn(), applyMuted);
    await record.startFollowing();
    const setItem = vi.spyOn(Storage.prototype, "setItem");

    expect(() =>
      handlers().onSnapshot?.([eventAt("8", "neha.notification.muted")], "9", false),
    ).toThrow("mute failed");

    expect(setItem).not.toHaveBeenCalled();
    expect(localStorage.getItem(CURSOR_KEY)).toBe("7");
  });

  it("keeps the previous cursor when a live event fails, then advances on redelivery", async () => {
    localStorage.setItem(CURSOR_KEY, "7");
    let fail = true;
    const apply = vi.fn((event: RecordEvent) => {
      if (event.seq === "8" && fail) {
        fail = false;
        throw new Error("event failed");
      }
    });
    const { record, handlers } = feed(apply);
    await record.startFollowing();
    const setItem = vi.spyOn(Storage.prototype, "setItem");

    expect(() => handlers().onEvent?.(eventAt("8"))).toThrow("event failed");
    expect(setItem).not.toHaveBeenCalled();
    expect(localStorage.getItem(CURSOR_KEY)).toBe("7");

    // The Space redelivers the failed event after the reconnect.
    handlers().onEvent?.(eventAt("8"));
    expect(apply).toHaveBeenCalledTimes(2);
    expect(setItem).toHaveBeenCalledTimes(1);
    expect(localStorage.getItem(CURSOR_KEY)).toBe("8");
  });

  it("skips duplicate calibration and resume refreshes on warm initial boot but runs both on reconnect", async () => {
    let handlers!: SubscriptionHandlers;
    const apply = vi.fn();
    const calibrate = vi.fn(async () => {});
    const refreshAfterResume = vi.fn(async () => {});
    const onResumed = vi.fn();
    const loadMutes = vi.fn(async () => {});
    const command = vi.fn(async (name: string) => {
      if (name === "space_settings") return { solo_local: false };
      if (name === "feature_flags") return { flags: {}, labs: [] };
      return [];
    });
    const record = createRecordFeed({
      commands: {
        command,
        subscribe: vi.fn(async (value: SubscriptionHandlers) => {
          handlers = value;
        }),
        supportsAutomations: () => false,
        supportsFeatureFlags: () => true,
      } as unknown as Commands,
      updateShell: vi.fn(),
      updateChat: vi.fn(),
      applyRecordEvent: apply,
      applyMutedEvent: vi.fn(),
      calibrate,
      refreshAfterResume,
      onResumed,
      loadMutes,
      startPresence: vi.fn(),
      setAutomationsSupported: vi.fn(),
      markMutesLoaded: vi.fn(),
      orderBots: (bots) => bots,
      seedChats: vi.fn(),
      seedGroups: vi.fn(),
      activeConversation: () => null,
      activeId: () => null,
      isMobile: () => false,
      remember: vi.fn(),
      selectConversation: vi.fn(async () => {}),
    });

    // Warm boot: `startFollowing()` and `loadWorkspace()` run together on a fresh socket.
    const follow = record.startFollowing();
    const workspace = record.loadWorkspace(false);
    await Promise.all([follow, workspace]);

    // First snapshot arrives with `resumed = true` from a persisted cursor.
    handlers.onSnapshot?.(snapshotEvents(2), "12", true);
    await Promise.resolve();

    expect(apply).toHaveBeenCalledTimes(2);
    expect(localStorage.getItem(CURSOR_KEY)).toBe("12");
    expect(calibrate).toHaveBeenCalledTimes(1);
    expect(calibrate).toHaveBeenCalledWith({ skipListsAndActive: true });
    expect(refreshAfterResume).not.toHaveBeenCalled();
    expect(onResumed).not.toHaveBeenCalled();
    // The initial read and the new generation opened by the resumed snapshot.
    expect(loadMutes).toHaveBeenCalledTimes(2);
    expect(command.mock.calls.filter(([name]) => name === "feature_flags")).toHaveLength(1);

    // Mid-session reconnect: `resumed = true` after initial boot must still run full calibration.
    handlers.onSnapshot?.([], "15", true);
    await Promise.resolve();

    expect(calibrate).toHaveBeenCalledTimes(2);
    expect(calibrate).toHaveBeenLastCalledWith(undefined);
    expect(refreshAfterResume).toHaveBeenCalledTimes(1);
    expect(onResumed).toHaveBeenCalledTimes(1);
    expect(loadMutes).toHaveBeenCalledTimes(3);
    expect(command.mock.calls.filter(([name]) => name === "feature_flags")).toHaveLength(2);
  });

  it("starts a fresh mute read when the cursor expires", async () => {
    let handlers!: SubscriptionHandlers;
    const loadMutes = vi.fn(async () => {});
    const invalidateMutes = vi.fn();
    const record = createRecordFeed({
      commands: {
        command: vi.fn(async () => []),
        subscribe: vi.fn(async (value: SubscriptionHandlers) => {
          handlers = value;
        }),
        supportsAutomations: () => false,
      } as unknown as Commands,
      updateShell: vi.fn(),
      updateChat: vi.fn(),
      applyRecordEvent: vi.fn(),
      applyMutedEvent: vi.fn(),
      calibrate: vi.fn(async () => {}),
      refreshAfterResume: vi.fn(async () => {}),
      loadMutes,
      invalidateMutes,
      startPresence: vi.fn(),
      setAutomationsSupported: vi.fn(),
      markMutesLoaded: vi.fn(),
      orderBots: (bots) => bots,
      seedChats: vi.fn(),
      seedGroups: vi.fn(),
      activeConversation: () => null,
      activeId: () => null,
      isMobile: () => false,
      remember: vi.fn(),
      selectConversation: vi.fn(async () => {}),
    });
    await record.startFollowing();
    expect(loadMutes).toHaveBeenCalledTimes(1);

    handlers.onCursorExpired?.();

    expect(invalidateMutes).toHaveBeenCalledTimes(1);
    expect(loadMutes).toHaveBeenCalledTimes(2);
    expect(localStorage.getItem(CURSOR_KEY)).toBeNull();
  });

  it("folds a resumed page before taking the generation's mute read baseline", async () => {
    let handlers!: SubscriptionHandlers;
    const order: string[] = [];
    let failReplay = false;
    const record = createRecordFeed({
      commands: {
        command: vi.fn(async () => []),
        subscribe: vi.fn(async (value: SubscriptionHandlers) => {
          handlers = value;
        }),
        supportsAutomations: () => false,
      } as unknown as Commands,
      updateShell: vi.fn(),
      updateChat: vi.fn(),
      applyRecordEvent: vi.fn(() => {
        order.push("event");
        if (failReplay) throw new Error("replay failed");
      }),
      applyMutedEvent: vi.fn(() => order.push("muted")),
      calibrate: vi.fn(async () => {}),
      refreshAfterResume: vi.fn(async () => {}),
      loadMutes: vi.fn(async () => {
        order.push("mutes");
      }),
      invalidateMutes: vi.fn(() => order.push("invalidate")),
      startPresence: vi.fn(),
      setAutomationsSupported: vi.fn(),
      markMutesLoaded: vi.fn(),
      orderBots: (bots) => bots,
      seedChats: vi.fn(),
      seedGroups: vi.fn(),
      activeConversation: () => null,
      activeId: () => null,
      isMobile: () => false,
      remember: vi.fn(),
      selectConversation: vi.fn(async () => {}),
    });
    await record.startFollowing();
    handlers.onSnapshot?.([], "1", false);
    order.length = 0;

    handlers.onSnapshot?.([eventAt("8", "neha.notification.muted")], "9", true);
    expect(order).toEqual(["invalidate", "event", "mutes"]);
    for (let tick = 0; tick < 8; tick += 1) await Promise.resolve();

    // A page whose replay throws still ensures the new generation asks for
    // its own table after the events it did fold.
    order.length = 0;
    failReplay = true;
    expect(() =>
      handlers.onSnapshot?.([eventAt("10", "neha.notification.muted")], "10", true),
    ).toThrow("replay failed");
    expect(order).toEqual(["invalidate", "event", "mutes"]);
  });

  it("treats a post-error reconnect snapshot as a real resume even if no boot snapshot landed", async () => {
    let handlers!: SubscriptionHandlers;
    const calibrate = vi.fn(async () => {});
    const refreshAfterResume = vi.fn(async () => {});
    const command = vi.fn(async (name: string) => {
      if (name === "space_settings") return { solo_local: false };
      if (name === "feature_flags") return { flags: {}, labs: [] };
      return [];
    });
    const record = createRecordFeed({
      commands: {
        command,
        subscribe: vi.fn(async (value: SubscriptionHandlers) => {
          handlers = value;
        }),
        supportsAutomations: () => false,
        supportsFeatureFlags: () => true,
      } as unknown as Commands,
      updateShell: vi.fn(),
      updateChat: vi.fn(),
      applyRecordEvent: vi.fn(),
      applyMutedEvent: vi.fn(),
      calibrate,
      refreshAfterResume,
      loadMutes: vi.fn(async () => {}),
      startPresence: vi.fn(),
      setAutomationsSupported: vi.fn(),
      markMutesLoaded: vi.fn(),
      orderBots: (bots) => bots,
      seedChats: vi.fn(),
      seedGroups: vi.fn(),
      activeConversation: () => null,
      activeId: () => null,
      isMobile: () => false,
      remember: vi.fn(),
      selectConversation: vi.fn(async () => {}),
    });

    await Promise.all([record.startFollowing(), record.loadWorkspace(false)]);
    handlers.onError?.(new ProtocolError("closed", "socket dropped before first snapshot", false));

    handlers.onSnapshot?.([], "20", true);
    await Promise.resolve();

    expect(calibrate).toHaveBeenCalledWith(undefined);
    expect(refreshAfterResume).toHaveBeenCalledTimes(1);
  });

  it("runs both markAllGapped and onResumed on a mid-session non-resumed WS gap", async () => {
    let handlers!: SubscriptionHandlers;
    const markAllGapped = vi.fn();
    const onResumed = vi.fn();
    const refreshAfterResume = vi.fn(async () => {});
    const calibrate = vi.fn(async () => {});
    const command = vi.fn(async (name: string) => {
      if (name === "space_settings") return { solo_local: false };
      if (name === "feature_flags") return { flags: {}, labs: [] };
      return [];
    });
    const record = createRecordFeed({
      commands: {
        command,
        subscribe: vi.fn(async (value: SubscriptionHandlers) => {
          handlers = value;
        }),
        supportsAutomations: () => false,
        supportsFeatureFlags: () => true,
      } as unknown as Commands,
      updateShell: vi.fn(),
      updateChat: vi.fn(),
      applyRecordEvent: vi.fn(),
      applyMutedEvent: vi.fn(),
      calibrate,
      markAllGapped,
      onResumed,
      refreshAfterResume,
      loadMutes: vi.fn(async () => {}),
      startPresence: vi.fn(),
      setAutomationsSupported: vi.fn(),
      markMutesLoaded: vi.fn(),
      orderBots: (bots) => bots,
      seedChats: vi.fn(),
      seedGroups: vi.fn(),
      activeConversation: () => null,
      activeId: () => null,
      isMobile: () => false,
      remember: vi.fn(),
      selectConversation: vi.fn(async () => {}),
    });

    await Promise.all([record.startFollowing(), record.loadWorkspace(false)]);
    // Initial boot snapshot skips duplicate resume work.
    handlers.onSnapshot?.([], "10", false);
    expect(markAllGapped).toHaveBeenCalledTimes(1);
    expect(onResumed).not.toHaveBeenCalled();

    // Mid-session cursor-expired gap must mark caches gapped AND trigger resume refreshes (boards/entity refs).
    handlers.onSnapshot?.([], "42", false);
    expect(markAllGapped).toHaveBeenCalledTimes(2);
    expect(onResumed).toHaveBeenCalledTimes(1);
    expect(refreshAfterResume).toHaveBeenCalledTimes(1);
  });

  it("marks resumed page events historical for the mute fold", async () => {
    const apply = vi.fn();
    const { record, handlers } = feed(apply);
    await record.startFollowing();

    handlers().onSnapshot?.([eventAt("8", "neha.notification.muted")], "9", true);

    expect(apply).toHaveBeenCalledWith(expect.anything(), { historical: true });
  });

  it("does not replay mute events after calibration overwrites the page", async () => {
    let handlers!: SubscriptionHandlers;
    let releaseCalibration!: () => void;
    const apply = vi.fn();
    const record = createRecordFeed({
      commands: {
        subscribe: vi.fn(async (value: SubscriptionHandlers) => {
          handlers = value;
        }),
        supportsAutomations: () => false,
      } as unknown as Commands,
      updateShell: vi.fn(),
      updateChat: vi.fn(),
      applyRecordEvent: apply,
      applyMutedEvent: vi.fn(),
      calibrate: vi.fn(
        () =>
          new Promise<void>((resolve) => {
            releaseCalibration = resolve;
          }),
      ),
      refreshAfterResume: vi.fn(async () => {}),
      loadMutes: vi.fn(async () => {}),
      startPresence: vi.fn(),
      setAutomationsSupported: vi.fn(),
      markMutesLoaded: vi.fn(),
      orderBots: (bots) => bots,
      seedChats: vi.fn(),
      seedGroups: vi.fn(),
      activeConversation: () => null,
      activeId: () => null,
      isMobile: () => false,
      remember: vi.fn(),
      selectConversation: vi.fn(async () => {}),
    });
    await record.startFollowing();
    handlers.onSnapshot?.([], "1", false);
    await Promise.resolve();
    apply.mockClear();

    // The live mute event lands while calibration is reading; it is folded
    // immediately and must not be replayed over the answer afterwards.
    const muted = eventAt("2", "neha.notification.muted");
    handlers.onEvent?.(muted);
    expect(apply).toHaveBeenCalledTimes(1);
    releaseCalibration();
    await Promise.resolve();
    await Promise.resolve();
    expect(apply).toHaveBeenCalledTimes(1);
    expect(apply).toHaveBeenCalledWith(muted);
  });
});
