import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Conversation } from "@/shared/api";
import { createRefreshScheduler } from "./refreshScheduler";
import { createRuntimeEpochs } from "./runtimeEpochs";

const chat = { id: "c1" } as Conversation;

function scheduler() {
  const refreshActive = vi.fn(async () => {});
  const value = createRefreshScheduler({
    epochs: createRuntimeEpochs(),
    activeConversation: () => chat,
    refreshActive,
    queueCalibrate: vi.fn(),
  });
  return { value, refreshActive };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("the Chat refresh scheduler", () => {
  it("unions the scopes queued in one debounce window into one read", async () => {
    const { value, refreshActive } = scheduler();
    value.queueRefresh({ messages: true });
    value.queueRefresh({ files: true });
    value.queueRefresh({ messages: true });
    await vi.advanceTimersByTimeAsync(50);

    expect(refreshActive).toHaveBeenCalledTimes(1);
    expect(refreshActive).toHaveBeenCalledWith(chat, 0, { messages: true, files: true });
  });

  it("keeps a full read when any caller in the window names no scope", async () => {
    const { value, refreshActive } = scheduler();
    value.queueRefresh({ messages: true });
    value.queueRefresh();
    await vi.advanceTimersByTimeAsync(50);

    expect(refreshActive).toHaveBeenCalledTimes(1);
    expect(refreshActive).toHaveBeenCalledWith(chat, 0, undefined);
  });

  it("discards a pending refresh timer and scope on session reset", async () => {
    const { value, refreshActive } = scheduler();
    value.queueRefresh({ messages: true });
    value.reset();
    await vi.advanceTimersByTimeAsync(50);

    expect(refreshActive).not.toHaveBeenCalled();

    value.queueRefresh({ files: true });
    await vi.advanceTimersByTimeAsync(50);

    expect(refreshActive).toHaveBeenCalledTimes(1);
    expect(refreshActive).toHaveBeenCalledWith(chat, 0, { files: true });
  });
});
