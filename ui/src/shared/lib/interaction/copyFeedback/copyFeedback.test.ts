import { createRoot, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { holdFocusIn } from "../focusTrap";
import { COPY_FEEDBACK_RESET_MS, createCopyFeedback } from "./copyFeedback";

afterEach(() => {
  vi.useRealTimers();
  Reflect.deleteProperty(navigator, "clipboard");
  Reflect.deleteProperty(document, "execCommand");
  vi.restoreAllMocks();
});

function setClipboard(writeText: ReturnType<typeof vi.fn>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

/** Installs the synchronous copy command an insecure origin depends on. */
function setCopyCommand(exec: ReturnType<typeof vi.fn>) {
  Object.defineProperty(document, "execCommand", { configurable: true, value: exec });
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

describe("the copy command fallback", () => {
  beforeEach(() => {
    // jsdom's `select()` only sets the selection; Chromium focuses the control
    // first, and the command copies only while that control holds focus. Mirror
    // the browser so these cases exercise the real contract.
    vi.spyOn(HTMLTextAreaElement.prototype, "select").mockImplementation(function (
      this: HTMLTextAreaElement,
    ) {
      this.focus();
      this.setSelectionRange(0, this.value.length);
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("writes through the copy command on an origin with no async clipboard", async () => {
    // An insecure origin (a LAN http:// address) omits navigator.clipboard while
    // the copy command still reaches the clipboard from the click's activation.
    // The transient field is read inside the command, which is the state the
    // browser copies and the only moment it exists.
    const selected: Array<{ value: string; start: number; end: number }> = [];
    const exec = vi.fn(() => {
      const field = document.querySelector("textarea");
      if (!(field instanceof HTMLTextAreaElement)) return false;
      selected.push({
        value: field.value,
        start: field.selectionStart ?? -1,
        end: field.selectionEnd ?? -1,
      });
      return true;
    });
    setCopyCommand(exec);

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback();
    });

    try {
      expect(await feedback.copy("把票务相关代码库准备在工作区里")).toBe("copied");
      flush();
      expect(feedback.state()).toBe("copied");
      expect(exec).toHaveBeenCalledWith("copy");
      // What the command copies is exactly the requested text, and the
      // transient field never stays in the document.
      expect(selected).toHaveLength(1);
      expect(selected[0]?.value).toBe("把票务相关代码库准备在工作区里");
      // The whole field is selected, so the command copies all of it.
      expect(selected[0]?.start).toBe(0);
      expect(selected[0]?.end).toBe("把票务相关代码库准备在工作区里".length);
      expect(document.querySelector("textarea")).toBeNull();
    } finally {
      dispose();
    }
  });

  it("falls back to the copy command when the async write is refused", async () => {
    const writeText = vi.fn(async () => {
      throw new DOMException("Write permission denied.", "NotAllowedError");
    });
    setClipboard(writeText);
    const exec = vi.fn(() => true);
    setCopyCommand(exec);

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback();
    });

    try {
      expect(await feedback.copy("hello")).toBe("copied");
      expect(writeText).toHaveBeenCalledWith("hello");
      expect(exec).toHaveBeenCalledWith("copy");
    } finally {
      dispose();
    }
  });

  it("reports failure when the copy command is missing or refuses", async () => {
    // jsdom and a hardened browser have no copy command at all.
    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback({ resetOnFail: false });
    });

    try {
      expect(await feedback.copy("hello")).toBe("failed");
      flush();
      expect(feedback.state()).toBe("failed");

      // A command that reports a refused copy fails the same way.
      setCopyCommand(vi.fn(() => false));
      expect(await feedback.copy("hello")).toBe("failed");
    } finally {
      dispose();
    }
  });

  it("returns focus to the control and leaves no field behind", async () => {
    // The suite's `select()` mock moves focus first, as Chromium does, so this
    // assertion fails when the focus restore is deleted.
    const button = document.createElement("button");
    document.body.append(button);
    button.focus();
    setCopyCommand(vi.fn(() => true));

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback();
    });

    try {
      expect(await feedback.copy("hello")).toBe("copied");
      expect(document.activeElement).toBe(button);
      expect(document.querySelector("textarea")).toBeNull();
    } finally {
      dispose();
      button.remove();
    }
  });

  /** A dialog surface with the shell's real keyboard hold, plus a copy control. */
  function heldSurface() {
    const panel = document.createElement("div");
    const button = document.createElement("button");
    const cancel = document.createElement("button");
    panel.append(button, cancel);
    document.body.append(panel);
    const release = holdFocusIn({ panel: () => panel, fallback: () => cancel });
    // The command reads the field that currently holds focus, as Chromium does.
    const copied: string[] = [];
    setCopyCommand(
      vi.fn(() => {
        const field = document.activeElement;
        if (field instanceof HTMLTextAreaElement) copied.push(field.value);
        return true;
      }),
    );
    return { panel, button, cancel, release, copied };
  }

  it("keeps the copy inside a surface that holds the keyboard", async () => {
    // Every dialog holds focus through `holdFocusIn`: a control that lands
    // outside its panel is pulled back. Chromium applies `execCommand("copy")`
    // only while the transient field holds focus, so a field appended to the
    // body would report an accepted copy and copy nothing.
    const surface = heldSurface();
    surface.button.focus();

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback({ resetOnFail: false });
    });

    try {
      expect(await feedback.copy("NEHA-PAIR-CODE-123")).toBe("copied");
      expect(surface.copied).toEqual(["NEHA-PAIR-CODE-123"]);
    } finally {
      dispose();
      surface.release();
      surface.panel.remove();
    }
  });

  it("copies inside a held surface when the control disabled itself first", async () => {
    // Creating an invitation disables its button while the request is in
    // flight, and the browser fixes the focused element up to the document
    // body. The surface still holds the keyboard, so the copy must land there
    // rather than report a failure on an insecure origin.
    const surface = heldSurface();
    surface.button.focus();
    surface.button.disabled = true;
    // Chromium drops the focus to the body once the focused control disables.
    (document.activeElement as HTMLElement | null)?.blur();
    // Pin the condition this case exists for: jsdom keeps the disabled button
    // focused, so without the blur above the copy would take the anchor path and
    // this test would stop protecting the keyboard-holder fallback.
    expect(document.activeElement).toBe(document.body);

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback({ resetOnFail: false });
    });

    try {
      expect(await feedback.copy("INVITE-URL-ABC")).toBe("copied");
      expect(surface.copied).toEqual(["INVITE-URL-ABC"]);
    } finally {
      dispose();
      surface.release();
      surface.panel.remove();
    }
  });

  it("never claims a copy when the field could not keep focus", async () => {
    // No surface holds the keyboard, yet the browser refuses to move focus to
    // the field. The command then answers true with nothing selected, so the
    // write must report a failure instead of a copy that did not happen.
    document.body.focus();
    setCopyCommand(vi.fn(() => true));
    vi.spyOn(HTMLTextAreaElement.prototype, "select").mockImplementation(function (
      this: HTMLTextAreaElement,
    ) {
      // Selecting does not reach the field: focus stays where it was.
      this.setSelectionRange(0, this.value.length);
    });

    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback({ resetOnFail: false });
    });

    try {
      expect(await feedback.copy("hello")).toBe("failed");
      flush();
      expect(feedback.state()).toBe("failed");
    } finally {
      dispose();
    }
  });

  it("keeps the reader's own selection when the command runs", async () => {
    const other = document.createElement("p");
    other.textContent = "the reader selected this";
    document.body.append(other);
    const range = document.createRange();
    range.selectNodeContents(other);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);

    const copied: string[] = [];
    setCopyCommand(
      vi.fn(() => {
        const field = document.activeElement;
        if (field instanceof HTMLTextAreaElement) copied.push(field.value);
        return true;
      }),
    );
    let dispose!: () => void;
    let feedback!: ReturnType<typeof createCopyFeedback>;
    createRoot((d) => {
      dispose = d;
      feedback = createCopyFeedback();
    });

    try {
      expect(await feedback.copy("copied text")).toBe("copied");
      expect(copied).toEqual(["copied text"]);
      // The reader's selection comes back untouched.
      expect(window.getSelection()?.toString()).toBe("the reader selected this");
    } finally {
      dispose();
      other.remove();
      selection?.removeAllRanges();
    }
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
