import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { GroupAction } from "../GroupActionDialog";
import { chatPortsFromFlat } from "./chatPorts.testkit";
import { useChatOverlay } from "./useChatOverlay";

function mountOverlay(onThreadClosed?: (thread: string) => boolean | undefined) {
  const [threadId, setThreadId] = createSignal<string | null>(null);
  const [retiring, setRetiring] = createSignal(false);
  const [membersOpen, setMembersOpen] = createSignal(false);
  const [groupAction, setGroupAction] = createSignal<GroupAction | null>(null);
  const [canvasOpen, setCanvasOpen] = createSignal(false);
  const [openedThreadFromBoard, setOpenedThreadFromBoard] = createSignal(false);
  const [threadWide, setThreadWide] = createSignal(false);
  const [threadFocusRequest, setThreadFocusRequest] = createSignal(0);
  const calls = {
    onCloseThread: vi.fn(),
    onThreadClosed: vi.fn(onThreadClosed ?? (() => false)),
    onRetiring: vi.fn(),
    loadThreads: vi.fn(),
  };
  const ports = chatPortsFromFlat({
    conversationId: "g1",
    get retiring() {
      return retiring();
    },
    group: null,
    threadRequest: null,
  });
  let overlay!: ReturnType<typeof useChatOverlay>;
  const dispose = createRoot((dispose) => {
    overlay = useChatOverlay(ports, {
      membersOpen,
      setMembersOpen,
      groupAction,
      setGroupAction,
      threadId,
      setThreadId,
      canvasOpen,
      setCanvasOpen,
      setOpenedThreadFromBoard,
      setThreadWide,
      setThreadFocusRequest,
      compactThread: () => false,
      loadThreads: calls.loadThreads,
      onCloseThread: calls.onCloseThread,
      onThreadClosed: calls.onThreadClosed,
      onRetiring: calls.onRetiring,
    });
    flush();
    return dispose;
  });
  return { overlay, calls, dispose, setRetiring, threadId };
}

function triggerPair(): { trigger: HTMLButtonElement; other: HTMLButtonElement } {
  const trigger = document.createElement("button");
  const other = document.createElement("button");
  trigger.textContent = "Thread trigger";
  other.textContent = "Other control";
  document.body.append(trigger, other);
  return { trigger, other };
}

async function settleMicrotasks(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

beforeEach(() => {
  history.replaceState(null, "");
});

afterEach(() => {
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

describe("useChatOverlay closeThread focus return", () => {
  it("does not move focus when the Thread closes programmatically", async () => {
    const { overlay, calls, dispose, threadId } = mountOverlay(() => false);
    const { trigger, other } = triggerPair();
    try {
      trigger.focus();
      flush(() => overlay.openThread("t1"));
      expect(threadId()).toBe("t1");
      other.focus();
      const triggerFocus = vi.spyOn(trigger, "focus");

      flush(() => overlay.closeThread(false));
      await settleMicrotasks();

      expect(threadId()).toBeNull();
      expect(calls.onThreadClosed).not.toHaveBeenCalled();
      expect(triggerFocus).not.toHaveBeenCalled();
      expect(document.activeElement).toBe(other);
    } finally {
      dispose();
    }
  });

  it("returns focus to the old trigger when no host takes it over", async () => {
    const { overlay, calls, dispose } = mountOverlay(() => false);
    const { trigger, other } = triggerPair();
    try {
      trigger.focus();
      flush(() => overlay.openThread("t1"));
      other.focus();
      const triggerFocus = vi.spyOn(trigger, "focus");

      flush(() => overlay.closeThread(true));
      await settleMicrotasks();

      expect(calls.onThreadClosed).toHaveBeenCalledWith("t1");
      expect(triggerFocus).toHaveBeenCalledWith({ preventScroll: true });
      expect(document.activeElement).toBe(trigger);
    } finally {
      dispose();
    }
  });

  it("leaves focus to the host when the closed Thread restores it", async () => {
    const { overlay, calls, dispose } = mountOverlay(() => true);
    const { trigger, other } = triggerPair();
    try {
      trigger.focus();
      flush(() => overlay.openThread("t1"));
      other.focus();
      const triggerFocus = vi.spyOn(trigger, "focus");

      flush(() => overlay.closeThread(true));
      await settleMicrotasks();

      expect(calls.onThreadClosed).toHaveBeenCalledWith("t1");
      expect(triggerFocus).not.toHaveBeenCalled();
      expect(document.activeElement).toBe(other);
    } finally {
      dispose();
    }
  });
});
