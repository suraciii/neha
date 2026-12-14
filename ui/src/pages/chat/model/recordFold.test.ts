import { describe, expect, it, vi } from "vitest";
import type { Bot, RecordEvent } from "@/shared/api";
import { handleRecordEvent } from "./recordFold";
import type { RecordHost } from "./recordHost";
import type { ChatState } from "./store";

function bot(description: string): Bot {
  return {
    id: "b1",
    owner: "u1",
    name: "Scout",
    description,
  } as unknown as Bot;
}

function host(known: Bot) {
  const updateChat = vi.fn((patch: Partial<ChatState>) => patch);
  const refreshBots = vi.fn(() => Promise.resolve());
  const stub = {
    notifications: { applyEvent: () => false },
    desktop: { notify: vi.fn() },
    bots: { refreshBots },
    botPage: { reloadPageBot: vi.fn() },
    computers: { refreshComputers: vi.fn() },
    scheduler: { queueAttentionRefresh: vi.fn() },
    chat: { bots: [known], activeBot: known, pageBot: known },
    pageBotId: () => null,
    updateChat,
  } as unknown as RecordHost;
  return { host: stub, updateChat, refreshBots };
}

function updatedEvent(data: Record<string, unknown>): RecordEvent {
  return {
    seq: "5",
    kind: "neha.bot.updated",
    version: 1,
    at: "2026-01-02T10:00:00.000Z",
    author: { kind: "user", id: "u2" },
    data,
  } as unknown as RecordEvent;
}

describe("Bot update events", () => {
  it("updates a shared Bot's description without another read", () => {
    const world = host(bot("Old"));
    handleRecordEvent(world.host, updatedEvent({ bot: "b1", description: "Runs the parser." }));
    expect(world.updateChat).toHaveBeenCalledTimes(1);
    const patch = world.updateChat.mock.calls[0]?.[0];
    expect(patch?.bots?.[0]?.description).toBe("Runs the parser.");
    expect(patch?.activeBot?.description).toBe("Runs the parser.");
    expect(patch?.pageBot?.description).toBe("Runs the parser.");
    // The page still reads the authoritative Bot; the patch only closes the
    // gap until that answer lands.
    expect(world.refreshBots).toHaveBeenCalled();
  });

  it("clears a shared Bot's description in place", () => {
    const world = host(bot("Old"));
    handleRecordEvent(world.host, updatedEvent({ bot: "b1", clear_description: true }));
    expect(world.updateChat).toHaveBeenCalledTimes(1);
    const patch = world.updateChat.mock.calls[0]?.[0];
    const patched = patch?.bots?.[0];
    expect(patched).toBeDefined();
    // The clear has to overwrite the old value, not merely omit the field.
    expect(Object.hasOwn(patched ?? {}, "description")).toBe(true);
    expect(patched?.description).toBeUndefined();
    expect(patch?.activeBot?.description).toBeUndefined();
    expect(patch?.pageBot?.description).toBeUndefined();
  });
});
