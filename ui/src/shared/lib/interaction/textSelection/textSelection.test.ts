import { cleanup } from "@solidjs/testing-library";
import { createRoot, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import {
  characterRangeAt,
  createTextSelectionController,
  selectedTextWithin,
  type TextSelectionController,
} from "./textSelection";

const TEXT = "塔和倒影都在画面右侧";

function installClipboard(writeText: (text: string) => Promise<void>) {
  const mock = vi.fn(writeText);
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: mock },
  });
  return mock;
}

function selectRange(startNode: Node, startOffset: number, endNode: Node, endOffset: number) {
  const range = document.createRange();
  range.setStart(startNode, startOffset);
  range.setEnd(endNode, endOffset);
  const selection = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
  document.dispatchEvent(new Event("selectionchange"));
}

function charGeometry() {
  const original = Range.prototype.getBoundingClientRect;
  Range.prototype.getBoundingClientRect = function bounding(this: Range) {
    const start = this.startOffset;
    const end = this.endOffset;
    const left = start * 10;
    const right = Math.max(left + 10, end * 10);
    return {
      left,
      right,
      top: 0,
      bottom: 10,
      width: right - left,
      height: 10,
      x: left,
      y: 0,
      toJSON: () => ({}),
    } as DOMRect;
  };
  return () => {
    Range.prototype.getBoundingClientRect = original;
  };
}

describe("createTextSelectionController", () => {
  let root: HTMLElement;
  let textRoot: HTMLDivElement;
  let paragraph: HTMLParagraphElement;
  let outside: HTMLParagraphElement;
  let focusTarget: HTMLButtonElement;
  let controller: TextSelectionController;
  let disposeRoot: () => void;
  let restoreGeometry: (() => void) | null = null;

  beforeEach(() => {
    setLocale("en-US");
    document.body.replaceChildren();
    root = document.createElement("article");
    textRoot = document.createElement("div");
    textRoot.className = "chat__text";
    paragraph = document.createElement("p");
    paragraph.textContent = TEXT;
    textRoot.append(paragraph);
    root.append(textRoot);
    outside = document.createElement("p");
    outside.textContent = "另外一条";
    focusTarget = document.createElement("button");
    focusTarget.textContent = "trigger";
    document.body.append(root, outside, focusTarget);
    createRoot((dispose) => {
      disposeRoot = dispose;
      controller = createTextSelectionController();
    });
  });

  afterEach(() => {
    restoreGeometry?.();
    restoreGeometry = null;
    cleanup();
    disposeRoot?.();
    controller?.dispose();
    window.getSelection()?.removeAllRanges();
    Reflect.deleteProperty(document, "caretRangeFromPoint");
    Reflect.deleteProperty(document, "caretPositionFromPoint");
    Reflect.deleteProperty(navigator, "clipboard");
    document.body.replaceChildren();
  });

  function begin() {
    flush(() =>
      controller.begin({
        messageId: "m1",
        root,
        textRoot,
        paragraph,
        restoreFocus: () => focusTarget,
      }),
    );
  }

  it("preselects the pressed paragraph and keeps only in-message selections copyable", () => {
    begin();
    expect(controller.active()?.messageId).toBe("m1");
    expect(root.getAttribute("data-selecting-text")).toBe("true");
    expect(controller.canCopy()).toBe(true);
    expect(selectedTextWithin(textRoot)).toBe(TEXT);

    // A collapsed caret is not a selection.
    selectRange(paragraph.firstChild!, 2, paragraph.firstChild!, 2);
    flush();
    expect(controller.canCopy()).toBe(false);
    expect(selectedTextWithin(textRoot)).toBe("");

    // A selection whose endpoint leaves this Message is refused.
    selectRange(paragraph.firstChild!, 0, outside.firstChild!, 2);
    flush();
    expect(controller.canCopy()).toBe(false);
    expect(selectedTextWithin(textRoot)).toBe("");

    selectRange(paragraph.firstChild!, 0, paragraph.firstChild!, 3);
    flush();
    expect(controller.canCopy()).toBe(true);
    expect(selectedTextWithin(textRoot)).toBe("塔和倒");
  });

  it("picks first and last characters in both directions with real ranges", () => {
    restoreGeometry = charGeometry();
    const clickAt = (index: number) => {
      const range = document.createRange();
      range.setStart(paragraph.firstChild!, index);
      range.setEnd(paragraph.firstChild!, index);
      const rect = { left: index * 10, right: index * 10 + 10, top: 0, bottom: 10 } as DOMRect;
      Object.defineProperty(range, "getBoundingClientRect", { value: () => rect });
      Object.defineProperty(document, "caretRangeFromPoint", {
        configurable: true,
        value: () => range,
      });
      paragraph.dispatchEvent(
        new MouseEvent("click", {
          bubbles: true,
          cancelable: true,
          clientX: index * 10 + 5,
          clientY: 5,
        }),
      );
    };
    begin();
    flush(() => controller.toggleAdjust());
    expect(controller.step()).toBe(1);
    expect(controller.adjustLabel()).toBe("Tap first character");
    expect(controller.canCopy()).toBe(false);

    // First character "塔", then the fourth glyph "影".
    flush(() => clickAt(0));
    expect(controller.step()).toBe(2);
    expect(controller.adjustLabel()).toBe("Tap last character");
    flush(() => clickAt(3));
    expect(controller.step()).toBe(0);
    expect(controller.adjustLabel()).toBe("Select range");
    expect(selectedTextWithin(textRoot)).toBe("塔和倒影");
    expect(controller.canCopy()).toBe(true);

    // Reversed endpoints still build one forward range.
    flush(() => controller.toggleAdjust());
    flush(() => clickAt(TEXT.length - 1));
    flush(() => clickAt(0));
    expect(selectedTextWithin(textRoot)).toBe(TEXT);
    expect(controller.canCopy()).toBe(true);
  });

  it("disables copy while adjusting and resolves a grapheme at a point", () => {
    restoreGeometry = charGeometry();
    const textNode = paragraph.firstChild!;
    Object.defineProperty(document, "caretRangeFromPoint", {
      configurable: true,
      value: (x: number) => {
        const boundary = Math.min(TEXT.length, Math.max(0, Math.round(x / 10)));
        const range = document.createRange();
        range.setStart(textNode, boundary);
        range.setEnd(textNode, boundary);
        return range;
      },
    });
    const atLast = characterRangeAt(TEXT.length * 10 - 5, 5, textRoot);
    expect(atLast?.toString()).toBe("侧");
    const atFirst = characterRangeAt(5, 5, textRoot);
    expect(atFirst?.toString()).toBe("塔");

    begin();
    flush(() => controller.toggleAdjust());
    expect(controller.canCopy()).toBe(false);
    const write = installClipboard(async () => {});
    void controller.copySelected();
    expect(write).not.toHaveBeenCalled();
    // Toggling again cancels range picking.
    flush(() => controller.toggleAdjust());
    expect(controller.step()).toBe(0);
    expect(controller.canCopy()).toBe(true);
  });

  it("copies only the selected text, exits, and restores focus", async () => {
    const write = installClipboard(async () => {});
    begin();
    selectRange(paragraph.firstChild!, 0, paragraph.firstChild!, 4);
    flush();
    await controller.copySelected();
    expect(write).toHaveBeenCalledTimes(1);
    expect(write).toHaveBeenCalledWith("塔和倒影");
    expect(controller.active()).toBeNull();
    expect(root.hasAttribute("data-selecting-text")).toBe(false);
    expect(window.getSelection()?.isCollapsed).toBe(true);
    expect(document.activeElement).toBe(focusTarget);
    expect(controller.announcement()).toBe("Selected text copied");
  });

  it("keeps the selection on refusal and retries the same selected text", async () => {
    const write = installClipboard(async () => {
      throw new Error("denied");
    });
    begin();
    selectRange(paragraph.firstChild!, 2, paragraph.firstChild!, 5);
    flush();
    await controller.copySelected();
    expect(controller.active()?.messageId).toBe("m1");
    expect(controller.copyState()).toBe("failed");
    expect(controller.copyLabel()).toBe("Retry copy");
    expect(selectedTextWithin(textRoot)).toBe("倒影都");
    expect(controller.announcement()).toBe("Copy failed. Try again or use system copy.");

    write.mockImplementation(async () => {});
    await controller.copySelected();
    expect(write).toHaveBeenLastCalledWith("倒影都");
    expect(controller.active()).toBeNull();
    expect(document.activeElement).toBe(focusTarget);
  });

  it("exits on Escape, an outside pointer, or the system copy event", async () => {
    vi.useFakeTimers();
    try {
      begin();
      flush(() =>
        document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })),
      );
      expect(controller.active()).toBeNull();
      expect(document.activeElement).toBe(focusTarget);

      begin();
      flush(() =>
        document.body.dispatchEvent(
          new MouseEvent("pointerdown", { bubbles: true, cancelable: true }),
        ),
      );
      expect(controller.active()).toBeNull();

      begin();
      document.dispatchEvent(new Event("copy"));
      vi.advanceTimersByTime(0);
      flush();
      expect(controller.active()).toBeNull();
      expect(document.activeElement).toBe(focusTarget);
      expect(controller.announcement()).toBe("Selected text copied");
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not end when a pointer lands inside the text or the selection bar", () => {
    const bar = document.createElement("div");
    bar.setAttribute("data-selection-bar", "true");
    document.body.append(bar);
    begin();
    paragraph.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, cancelable: true }));
    expect(controller.active()).not.toBeNull();
    bar.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, cancelable: true }));
    expect(controller.active()).not.toBeNull();
  });
});
