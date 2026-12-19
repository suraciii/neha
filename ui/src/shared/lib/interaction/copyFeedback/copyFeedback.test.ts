import { createRoot, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { COPY_FEEDBACK_RESET_MS, createCopyFeedback } from "./copyFeedback";

afterEach(() => {
  vi.useRealTimers();
  Reflect.deleteProperty(navigator, "clipboard");
  vi.restoreAllMocks();
});

function setClipboard(writeText: ReturnType<typeof vi.fn>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

describe("createCopyFeedback", () => {
  it("tracks working -> copied -> idle across the reset window", async () => {
    vi.useFakeTimers();
    let resolveWrite: (() => void) | undefined;
    setClipboard(vi.fn(() => new Promise<void>((resolve) => (resolveWrite = resolve))));

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback();
    });

    try {
      expect(feedback.state()).toBe("idle");
      const pending = feedback.copy("hello");
      flush();
      expect(feedback.state()).toBe("working");

      resolveWrite?.();
      expect(await pending).toBe("copied");
      flush();
      expect(feedback.state()).toBe("copied");

      vi.advanceTimersByTime(COPY_FEEDBACK_RESET_MS - 1);
      flush();
      expect(feedback.state()).toBe("copied");
      vi.advanceTimersByTime(1);
      flush();
      expect(feedback.state()).toBe("idle");
    } finally {
      dispose();
    }
  });

  it("selects the fallback element on failure and respects resetOnFail", async () => {
    vi.useFakeTimers();
    setClipboard(vi.fn().mockRejectedValue(new Error("denied")));
    const pre = document.createElement("pre");
    pre.tabIndex = 0;
    pre.textContent = "neha login";
    document.body.append(pre);

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback({
        resetOnFail: false,
        fallbackElement: () => pre,
      });
    });

    try {
      expect(await feedback.copy("neha login")).toBe("failed");
      flush();
      expect(feedback.state()).toBe("failed");
      expect(document.activeElement).toBe(pre);
      expect(window.getSelection()?.toString()).toBe("neha login");

      vi.advanceTimersByTime(COPY_FEEDBACK_RESET_MS * 2);
      flush();
      expect(feedback.state()).toBe("failed");
    } finally {
      dispose();
      pre.remove();
    }
  });

  it("ignores stale completions after reset, overlap, or cleanup", async () => {
    const resolvers: Array<() => void> = [];
    setClipboard(
      vi.fn(
        () =>
          new Promise<void>((resolve) => {
            resolvers.push(resolve);
          }),
      ),
    );

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback();
    });

    // Reset cancels an in-flight copy.
    const first = feedback.copy("stale");
    feedback.reset();
    flush();
    expect(feedback.state()).toBe("idle");
    resolvers.shift()?.();
    expect(await first).toBe("cancelled");
    flush();
    expect(feedback.state()).toBe("idle");

    // Overlapping second copy supersedes the first.
    const older = feedback.copy("older");
    const newer = feedback.copy("newer");
    resolvers.shift()?.();
    expect(await older).toBe("cancelled");
    resolvers.shift()?.();
    expect(await newer).toBe("copied");
    flush();
    expect(feedback.state()).toBe("copied");

    // Cleanup cancels an in-flight copy and blocks subsequent calls.
    const duringDispose = feedback.copy("disposed");
    dispose();
    resolvers.shift()?.();
    expect(await duringDispose).toBe("cancelled");
    expect(await feedback.copy("after-dispose")).toBe("cancelled");
  });
});

class FakeClipboardItem {
  static calls: Array<Record<string, Blob>> = [];
  constructor(items: Record<string, Blob>) {
    FakeClipboardItem.calls.push(items);
  }
}

function setRichClipboard(write: ReturnType<typeof vi.fn>, writeText = vi.fn()) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { write, writeText },
  });
}

describe("copyRich", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    FakeClipboardItem.calls = [];
  });

  it("writes both MIME forms through the async clipboard", async () => {
    FakeClipboardItem.calls = [];
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    const write = vi.fn(async () => {});
    const writeText = vi.fn(async () => {});
    setRichClipboard(write, writeText);

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback();
    });

    try {
      const outcome = await feedback.copyRich("<p>Hello <strong>world</strong></p>", "Hello world");
      expect(outcome).toBe("copied");
      expect(write).toHaveBeenCalledTimes(1);
      expect(writeText).not.toHaveBeenCalled();
      const payload = FakeClipboardItem.calls[0];
      expect(payload?.["text/html"]).toBeInstanceOf(Blob);
      expect(payload?.["text/plain"]).toBeInstanceOf(Blob);
      expect(await payload?.["text/html"]?.text()).toBe("<p>Hello <strong>world</strong></p>");
      expect(await payload?.["text/plain"]?.text()).toBe("Hello world");
    } finally {
      dispose();
    }
  });

  it("falls back to clean plain text without ClipboardItem", async () => {
    setRichClipboard(
      vi.fn(),
      vi.fn(async () => {}),
    );
    const writeText = navigator.clipboard.writeText as ReturnType<typeof vi.fn>;

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback();
    });

    try {
      const outcome = await feedback.copyRich("<p>Hello</p>", "Hello");
      expect(outcome).toBe("copied");
      expect(writeText).toHaveBeenCalledWith("Hello");
    } finally {
      dispose();
    }
  });

  it("reports failure when neither the rich nor the plain write lands", async () => {
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    setRichClipboard(
      vi.fn(async () => {
        throw new Error("denied");
      }),
      vi.fn(async () => {
        throw new Error("denied");
      }),
    );

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback();
    });

    try {
      const outcome = await feedback.copyRich("<p>Hello</p>", "Hello");
      expect(outcome).toBe("failed");
      expect(feedback.state()).toBe("failed");
    } finally {
      dispose();
    }
  });
});
