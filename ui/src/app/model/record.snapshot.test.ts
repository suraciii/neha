import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands, RecordEvent, SubscriptionHandlers } from "@/shared/api";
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

function feed(apply: (event: RecordEvent) => void) {
  let handlers!: SubscriptionHandlers;
  const record = createRecordFeed({
    commands: {
      subscribe: vi.fn(async (value: SubscriptionHandlers) => {
        handlers = value;
      }),
      supportsStandingWork: () => false,
    } as unknown as Commands,
    updateShell: vi.fn(),
    updateChat: vi.fn(),
    applyRecordEvent: apply,
    applyMutedEvent: vi.fn(),
    calibrate: vi.fn(async () => {}),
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
  });
  return { record, handlers: () => handlers };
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
});
