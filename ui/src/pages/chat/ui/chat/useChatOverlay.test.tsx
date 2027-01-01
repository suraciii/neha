import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { currentHistoryOverlay, dismissHistoryOverlay } from "@/shared/lib/navigation";
import type { GroupAction } from "../GroupActionDialog";
import { chatPortsFromFlat } from "./chatPorts.testkit";
import { useChatOverlay } from "./useChatOverlay";

function mountOverlay(
  onThreadClosed?: (thread: string) => boolean | undefined,
  options: { compactThread?: () => boolean } = {},
) {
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
      compactThread: options.compactThread ?? (() => false),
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

describe("useChatOverlay closePage history handoff", () => {
  it("resolves closePage after popstate so the next Thread is not dropped", async () => {
    history.replaceState({ chat: "g1" }, "");
    const { overlay, dispose, threadId } = mountOverlay(() => false, {
      compactThread: () => true,
    });
    try {
      flush(() => overlay.showPage("pg1"));
      expect(overlay.openPage()).toBe("pg1");
      expect((history.state as { nehaOverlay?: { page?: string } } | null)?.nehaOverlay?.page).toBe(
        "pg1",
      );
      const closing = overlay.closePage();
      expect(closing).toBeInstanceOf(Promise);
      await closing;
      expect(overlay.openPage()).toBeNull();
      flush(() => overlay.openThread("t1"));
      expect(threadId()).toBe("t1");
    } finally {
      dispose();
    }
  });

  it("resolves closePage on popstate without waiting for the timeout", async () => {
    vi.useFakeTimers();
    try {
      history.replaceState({ chat: "g1" }, "");
      const { overlay, dispose } = mountOverlay(() => false, {
        compactThread: () => true,
      });
      try {
        flush(() => overlay.showPage("pg1"));
        const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
        const closing = overlay.closePage();
        expect(back).toHaveBeenCalledTimes(1);
        window.dispatchEvent(new PopStateEvent("popstate"));
        await closing;
        expect(overlay.openPage()).toBeNull();
        expect(vi.getTimerCount()).toBe(0);
      } finally {
        dispose();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("resolves closePage after the timeout when history.back steps nowhere", async () => {
    vi.useFakeTimers();
    try {
      history.replaceState({ chat: "g1" }, "");
      const { overlay, dispose, threadId } = mountOverlay(() => false, {
        compactThread: () => true,
      });
      try {
        flush(() => overlay.showPage("pg1"));
        const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
        const closing = overlay.closePage();
        if (!(closing instanceof Promise)) throw new Error("closePage did not wait for history");
        expect(back).toHaveBeenCalledTimes(1);
        let settled = false;
        void closing.then(() => {
          settled = true;
        });
        await vi.advanceTimersByTimeAsync(299);
        expect(settled).toBe(false);
        await vi.advanceTimersByTimeAsync(1);
        await closing;
        expect(overlay.openPage()).toBeNull();
        flush(() => overlay.openThread("t1"));
        expect(threadId()).toBe("t1");
      } finally {
        dispose();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("settles a closePage waiting on an overlay close when popstate never arrives", async () => {
    vi.useFakeTimers();
    try {
      history.replaceState({ chat: "g1" }, "");
      const { overlay, dispose, threadId } = mountOverlay(() => false, {
        compactThread: () => true,
      });
      try {
        flush(() => overlay.showPage("pg1"));
        const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
        const first = overlay.closePage();
        const second = overlay.closePage();
        expect(first).toBeInstanceOf(Promise);
        expect(second).toBeInstanceOf(Promise);
        expect(back).toHaveBeenCalledTimes(1);
        await vi.advanceTimersByTimeAsync(300);
        await Promise.all([first, second]);
        expect(overlay.openPage()).toBeNull();
        flush(() => overlay.openThread("t1"));
        expect(threadId()).toBe("t1");
      } finally {
        dispose();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not wedge overlayClosing when closeThread or closeMembers steps nowhere", async () => {
    vi.useFakeTimers();
    try {
      history.replaceState({ chat: "g1" }, "");
      const { overlay, dispose, threadId } = mountOverlay(() => false, {
        compactThread: () => true,
      });
      try {
        flush(() => overlay.openThread("t1"));
        expect(threadId()).toBe("t1");
        const back = vi.spyOn(window.history, "back").mockImplementation(() => {});

        flush(() => overlay.closeThread());
        expect(back).toHaveBeenCalledTimes(1);
        expect(threadId()).toBe("t1");

        await vi.advanceTimersByTimeAsync(299);
        expect(threadId()).toBe("t1");

        await vi.advanceTimersByTimeAsync(1);
        expect(threadId()).toBeNull();
        expect((history.state as { nehaOverlay?: unknown } | null)?.nehaOverlay).toBeNull();

        // Subsequent overlays can still open and close normally without wedging.
        flush(() => overlay.openMembers());
        flush(() => overlay.closeMembers());
        expect(back).toHaveBeenCalledTimes(2);
        await vi.advanceTimersByTimeAsync(300);
        expect((history.state as { nehaOverlay?: unknown } | null)?.nehaOverlay).toBeNull();
        flush(() => overlay.openThread("t2"));
        expect(threadId()).toBe("t2");
      } finally {
        dispose();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("settles a pending closePage cleanly on dispose without mutating history or restarting back", async () => {
    vi.useFakeTimers();
    try {
      history.replaceState({ chat: "g1" }, "");
      const { overlay, dispose } = mountOverlay(() => false, {
        compactThread: () => true,
      });
      flush(() => overlay.showPage("pg1"));
      const stateBeforeClose = history.state;
      const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
      const replaceState = vi.spyOn(window.history, "replaceState");

      const first = overlay.closePage();
      const second = overlay.closePage();
      expect(first).toBeInstanceOf(Promise);
      expect(second).toBeInstanceOf(Promise);
      expect(back).toHaveBeenCalledTimes(1);

      dispose();
      await Promise.all([first, second]);

      expect(vi.getTimerCount()).toBe(0);
      expect(back).toHaveBeenCalledTimes(1);
      expect(replaceState).not.toHaveBeenCalled();
      expect(history.state).toEqual(stateBeforeClose);
    } finally {
      vi.useRealTimers();
    }
  });

  it("drops an external origin when narrowing gives an open Page its own step", () => {
    const [compact, setCompact] = createSignal(false);
    history.replaceState({ chat: "g1" }, "");
    const { overlay, dispose } = mountOverlay(() => false, {
      compactThread: () => compact(),
    });
    try {
      flush(() => overlay.openThread("t1"));
      history.replaceState(
        { ...(history.state ?? {}), nehaNavOrigin: { kind: "chat", label: "Scout" } },
        "",
      );
      flush(() => overlay.showPage("pg1"));
      expect(history.state).toMatchObject({
        nehaOverlay: { kind: "thread", thread: "t1" },
        nehaNavOrigin: { kind: "chat", label: "Scout" },
      });

      setCompact(true);
      flush();
      expect(history.state).toMatchObject({
        nehaOverlay: { kind: "page", page: "pg1", thread: "t1" },
      });
      expect((history.state as { nehaNavOrigin?: unknown } | null)?.nehaNavOrigin).toBeUndefined();
    } finally {
      dispose();
    }
  });
});

describe("useChatOverlay Back across a same-Group Page and Thread", () => {
  it("closes a same-Group Page after Back without leaving the departed Thread beneath it", async () => {
    history.replaceState({ chat: "g1" }, "");
    const { overlay, dispose, threadId } = mountOverlay(() => false, {
      compactThread: () => true,
    });
    try {
      flush(() => overlay.showPage("pg1"));
      // D3=A: a Page link opens a same-Group Thread atomically and replaces
      // the open Page with that Thread before the first Back.
      history.pushState(
        {
          chat: "g1",
          nehaOverlay: { kind: "thread", thread: "t2" },
          nehaNavOrigin: { kind: "page" },
        },
        "",
      );
      flush(() => overlay.closePage());
      flush(() => overlay.openThread("t2"));
      expect(threadId()).toBe("t2");
      await settleMicrotasks();

      // First Back restores the Page and closes t2 beneath it.
      history.replaceState({ chat: "g1", nehaOverlay: { kind: "page", page: "pg1" } }, "");
      window.dispatchEvent(new PopStateEvent("popstate"));
      flush();
      expect(overlay.openPage()).toBe("pg1");
      expect(threadId()).toBeNull();

      // Second Back closes the Page back to the Group with no ghost Thread.
      history.replaceState({ chat: "g1" }, "");
      window.dispatchEvent(new PopStateEvent("popstate"));
      flush();
      expect(overlay.openPage()).toBeNull();
      expect(threadId()).toBeNull();
    } finally {
      dispose();
    }
  });

  it("restores the Page's own Thread beneath it when Back leaves another Thread", async () => {
    history.replaceState({ chat: "g1" }, "");
    const { overlay, dispose, threadId } = mountOverlay(() => false, {
      compactThread: () => true,
    });
    try {
      flush(() => overlay.openThread("t1"));
      flush(() => overlay.showPage("pg1"));
      // D3=A: from t1's Page the reader jumps to same-Group t2.
      history.pushState(
        {
          chat: "g1",
          nehaOverlay: { kind: "thread", thread: "t2" },
          nehaNavOrigin: { kind: "page" },
        },
        "",
      );
      flush(() => overlay.closePage());
      flush(() => overlay.openThread("t2"));
      expect(threadId()).toBe("t2");
      await settleMicrotasks();

      // Back to the Page scoped to t1 rebuilds t1 under the reader, not t2.
      history.replaceState(
        {
          chat: "g1",
          nehaOverlay: { kind: "page", page: "pg1", thread: "t1" },
        },
        "",
      );
      window.dispatchEvent(new PopStateEvent("popstate"));
      flush();
      expect(overlay.openPage()).toBe("pg1");
      expect(threadId()).toBe("t1");

      // Back again closes the Page and leaves t1 matching history.state.
      history.replaceState({ chat: "g1", nehaOverlay: { kind: "thread", thread: "t1" } }, "");
      window.dispatchEvent(new PopStateEvent("popstate"));
      flush();
      expect(overlay.openPage()).toBeNull();
      expect(threadId()).toBe("t1");
    } finally {
      dispose();
    }
  });

  it("shows an atomically recorded Page without pushing a second step", () => {
    history.replaceState({ chat: "g1" }, "");
    const { overlay, dispose } = mountOverlay(() => false, {
      compactThread: () => true,
    });
    const push = vi.spyOn(window.history, "pushState");
    try {
      history.replaceState({ chat: "g1", nehaOverlay: { kind: "page", page: "pg1" } }, "");
      flush(() => overlay.showPage("pg1"));
      expect(overlay.openPage()).toBe("pg1");
      expect(push).not.toHaveBeenCalled();
    } finally {
      dispose();
    }
  });

  it("ignores a second backToOrigin while the first history back is pending", async () => {
    vi.useFakeTimers();
    try {
      history.replaceState({ chat: "g1" }, "");
      const { overlay, dispose, threadId } = mountOverlay(() => false, {
        compactThread: () => true,
      });
      try {
        flush(() => overlay.openThread("t1"));
        const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
        flush(() => overlay.backToOrigin());
        flush(() => overlay.backToOrigin());
        expect(back).toHaveBeenCalledTimes(1);
        await vi.advanceTimersByTimeAsync(300);
        expect(threadId()).toBeNull();
        expect((history.state as { nehaOverlay?: unknown } | null)?.nehaOverlay).toBeUndefined();
      } finally {
        dispose();
      }
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("useChatOverlay overlay dismissal and close cancellation", () => {
  it("dismisses the mounted overlay stack synchronously without touching history", () => {
    history.replaceState({ chat: "g1" }, "");
    const { overlay, dispose, threadId } = mountOverlay(() => false, {
      compactThread: () => true,
    });
    try {
      flush(() => overlay.openThread("t1"));
      flush(() => overlay.showPage("pg1"));
      expect(overlay.openPage()).toBe("pg1");
      expect(threadId()).toBe("t1");
      expect(currentHistoryOverlay("g1")).toEqual({
        kind: "page",
        page: "pg1",
        thread: "t1",
      });
      const recorded = history.state;

      dismissHistoryOverlay("other");
      expect(overlay.openPage()).toBe("pg1");
      expect(threadId()).toBe("t1");

      dismissHistoryOverlay("g1");
      expect(currentHistoryOverlay("g1")).toBeNull();
      flush();
      expect(overlay.openPage()).toBeNull();
      expect(threadId()).toBeNull();
      expect(history.state).toEqual(recorded);
    } finally {
      dispose();
    }
  });

  it("cancels a pending Page close when a new Page opens and lets the new Page close", async () => {
    vi.useFakeTimers();
    try {
      history.replaceState({ chat: "g1" }, "");
      const { overlay, dispose } = mountOverlay(() => false, {
        compactThread: () => true,
      });
      try {
        flush(() => overlay.showPage("pg1"));
        const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
        const first = overlay.closePage();
        const second = overlay.closePage();
        if (!(first instanceof Promise) || !(second instanceof Promise)) {
          throw new Error("closePage did not wait for history");
        }
        expect(back).toHaveBeenCalledTimes(1);

        flush(() => overlay.showPage("pg2"));
        expect(overlay.openPage()).toBe("pg2");
        await vi.advanceTimersByTimeAsync(300);
        await Promise.all([first, second]);
        expect(overlay.openPage()).toBe("pg2");
        expect(back).toHaveBeenCalledTimes(1);
        expect(history.state).toMatchObject({
          nehaOverlay: { kind: "page", page: "pg2" },
        });

        const closing = overlay.closePage();
        if (!(closing instanceof Promise)) throw new Error("closePage did not wait for history");
        expect(back).toHaveBeenCalledTimes(2);
        await vi.advanceTimersByTimeAsync(300);
        await closing;
        expect(overlay.openPage()).toBeNull();
        expect(back).toHaveBeenCalledTimes(2);
      } finally {
        dispose();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("cancels a pending Thread close when the same or another Thread opens", async () => {
    vi.useFakeTimers();
    try {
      history.replaceState({ chat: "g1" }, "");
      const { overlay, dispose, threadId } = mountOverlay(() => false, {
        compactThread: () => true,
      });
      try {
        flush(() => overlay.openThread("t1"));
        const back = vi.spyOn(window.history, "back").mockImplementation(() => {});

        flush(() => overlay.closeThread());
        expect(back).toHaveBeenCalledTimes(1);
        flush(() => overlay.openThread("t1"));
        await vi.advanceTimersByTimeAsync(300);
        expect(threadId()).toBe("t1");
        expect(history.state).toMatchObject({
          nehaOverlay: { kind: "thread", thread: "t1" },
        });

        flush(() => overlay.closeThread());
        expect(back).toHaveBeenCalledTimes(2);
        flush(() => overlay.openThread("t2"));
        await vi.advanceTimersByTimeAsync(300);
        expect(threadId()).toBe("t2");
        expect(history.state).toMatchObject({
          nehaOverlay: { kind: "thread", thread: "t2" },
        });

        flush(() => overlay.closeThread());
        expect(back).toHaveBeenCalledTimes(3);
        await vi.advanceTimersByTimeAsync(300);
        expect(threadId()).toBeNull();
      } finally {
        dispose();
      }
    } finally {
      vi.useRealTimers();
    }
  });
});
