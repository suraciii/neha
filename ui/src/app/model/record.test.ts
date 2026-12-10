import { describe, expect, it, vi } from "vitest";
import type { Commands, RecordEvent } from "@/shared/api";
import { createRecordFeed } from "./record";

function event(seq: string): RecordEvent {
  return {
    seq,
    kind: "neha.notification.muted",
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "user", id: "u1" },
    data: {},
  } as unknown as RecordEvent;
}

function feedWith(overrides: { calibrate: () => Promise<void>; apply: () => void }) {
  return createRecordFeed({
    commands: { subscribe: vi.fn(), supportsStandingWork: () => false } as unknown as Commands,
    updateShell: vi.fn(),
    updateChat: vi.fn(),
    applyRecordEvent: overrides.apply,
    applyMutedEvent: vi.fn(),
    calibrate: overrides.calibrate,
    refreshAfterResume: vi.fn(async () => {}),
    loadMutes: vi.fn(async () => {}),
    startPresence: vi.fn(),
    setStandingSupported: vi.fn(),
    markMutesLoaded: vi.fn(),
    orderBots: (bots) => bots,
    seedChats: vi.fn(),
    seedGroups: vi.fn(),
    activeConversation: () => null,
    activeId: () => null,
    isMobile: () => false,
    remember: vi.fn(),
    selectConversation: vi.fn(async () => {}),
    loadPreviews: vi.fn(),
  });
}

describe("the record feed", () => {
  it("never replays a calibration's buffered events into the next session", async () => {
    let resolveCalibrate!: () => void;
    const calibrate = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          resolveCalibrate = resolve;
        }),
    );
    const apply = vi.fn();
    const feed = feedWith({ calibrate, apply });

    feed.queueCalibrate();
    expect(calibrate).toHaveBeenCalledTimes(1);
    // An event that lands while the page reads is applied once and buffered for
    // the replay that normally follows the answer.
    feed.handleRecordEvent(event("9"));
    expect(apply).toHaveBeenCalledTimes(1);

    // The session ends before the read answers: its buffered event belongs to
    // the workspace that is gone.
    feed.resetSession();
    resolveCalibrate();
    await Promise.resolve();
    await Promise.resolve();
    expect(apply).toHaveBeenCalledTimes(1);

    // The next session still calibrates.
    feed.queueCalibrate();
    expect(calibrate).toHaveBeenCalledTimes(2);
  });
});
