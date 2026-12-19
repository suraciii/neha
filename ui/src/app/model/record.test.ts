import { describe, expect, it, vi } from "vitest";
import type { Bot, Chat, Commands, Conversation, RecordEvent } from "@/shared/api";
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

const primaryBot = { id: "b1", primary: true, viewer_chat: "h1" } as unknown as Bot;
const primaryChat = { id: "h1", bot: "b1", owner: "u1" } as unknown as Chat;

function workspaceFeed(options: {
  command: (name: string) => Promise<unknown>;
  activeConversation?: () => Conversation | null;
  selectConversation?: (
    conversation: Conversation,
    focus?: string | null,
    message?: string | null,
    thread?: string | null,
  ) => Promise<void>;
}) {
  return createRecordFeed({
    commands: {
      command: options.command,
      subscribe: vi.fn(),
      supportsStandingWork: () => false,
    } as unknown as Commands,
    updateShell: vi.fn(),
    updateChat: vi.fn(),
    applyRecordEvent: vi.fn(),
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
    activeConversation: options.activeConversation ?? (() => null),
    activeId: () => null,
    isMobile: () => false,
    remember: vi.fn(),
    selectConversation: options.selectConversation ?? vi.fn(async () => {}),
  });
}

describe("the workspace read", () => {
  it("opens the Primary Bot's Chat when a queued read is the wide window's first success", async () => {
    let releaseProviderRead!: () => void;
    const providerRead = new Promise<void>((resolve) => {
      releaseProviderRead = resolve;
    });
    let providerReads = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "provider_list") {
        providerReads += 1;
        if (providerReads === 1) {
          await providerRead;
          throw new Error("the entry read failed");
        }
        return [];
      }
      if (name === "bot_list") return [primaryBot];
      if (name === "chat_list") return [primaryChat];
      return [];
    });
    const selectConversation = vi.fn(async () => {});
    const feed = workspaceFeed({ command, selectConversation });

    const entryRead = feed.loadWorkspace();
    expect(command).toHaveBeenCalledWith("provider_list");
    // While the entry read still waits, an event queues a background read that
    // asks for no selection; the entry read then fails, so the queued read is
    // the window's first successful snapshot.
    const queuedRead = feed.loadWorkspace(false);
    releaseProviderRead();
    await Promise.all([entryRead, queuedRead]);

    expect(selectConversation).toHaveBeenCalledWith(primaryChat, null, null, null);
  });

  it("does not select another Chat over a Conversation that is already open", async () => {
    const command = vi.fn(async (name: string) =>
      name === "bot_list" ? [primaryBot] : name === "chat_list" ? [primaryChat] : [],
    );
    const selectConversation = vi.fn(async () => {});
    const feed = workspaceFeed({
      command,
      activeConversation: () => primaryChat,
      selectConversation,
    });

    await feed.loadWorkspace(false);

    expect(selectConversation).not.toHaveBeenCalled();
  });
});
