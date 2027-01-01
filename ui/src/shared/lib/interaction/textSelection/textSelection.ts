// In-place text selection for one Message on a touch screen.
//
// The Message keeps its own reading layout while a selection bar takes over
// the header. This module owns the real Range/Selection work, the two-point
// fallback for browsers without draggable handles, and the clipboard handoff;
// the header and the Sheet render controls from its signals.

import { type Accessor, createMemo, createSignal, onCleanup } from "solid-js";

import { t } from "@/shared/i18n";

export type TextSelectionStep = 0 | 1 | 2;
export type TextSelectionCopyState = "idle" | "failed" | "copied";

export interface TextSelectionEntry {
  messageId: string;
  // The Message root that gets the selecting outline.
  root: HTMLElement;
  // The Message's body text container; all ranges must stay inside it.
  textRoot: HTMLElement;
  // The pressed paragraph or list item, when the finger named one.
  paragraph?: Element | null;
  // Returns the control to focus when the mode exits.
  restoreFocus?: () => HTMLElement | undefined;
}

export interface TextSelectionController {
  active: Accessor<{ messageId: string } | null>;
  step: Accessor<TextSelectionStep>;
  copyState: Accessor<TextSelectionCopyState>;
  announcement: Accessor<string>;
  receipt: Accessor<string>;
  adjustLabel: Accessor<string>;
  adjustPressed: Accessor<boolean>;
  copyLabel: Accessor<string>;
  canCopy: Accessor<boolean>;
  begin: (entry: TextSelectionEntry) => void;
  end: (options?: { restoreFocus?: boolean }) => void;
  toggleAdjust: () => void;
  copySelected: () => Promise<void>;
  dispose: () => void;
}

const SELECTING_ATTRIBUTE = "data-selecting-text";

function selectionFor(root: Node): Selection | null {
  if (typeof window === "undefined" || typeof window.getSelection !== "function") return null;
  const selection = window.getSelection();
  if (selection === null || selection.rangeCount === 0 || selection.isCollapsed) return null;
  if (!root.contains(selection.anchorNode) || !root.contains(selection.focusNode)) return null;
  for (let index = 0; index < selection.rangeCount; index += 1) {
    const range = selection.getRangeAt(index);
    if (!root.contains(range.startContainer) || !root.contains(range.endContainer)) return null;
  }
  return selection;
}

/** The selected text when the whole selection stays inside `root`; else "". */
export function selectedTextWithin(root: Node): string {
  const selection = selectionFor(root);
  return selection?.toString() ?? "";
}

/** Whether a real, non-collapsed selection lives inside `root`. */
export function selectionWithin(root: Node): Selection | null {
  return selectionFor(root);
}

interface CaretHit {
  node: Node;
  offset: number;
}

function caretAt(x: number, y: number): CaretHit | null {
  if (typeof document === "undefined") return null;
  const doc = document as Document & {
    caretPositionFromPoint?: (x: number, y: number) => { offsetNode: Node; offset: number } | null;
    caretRangeFromPoint?: (x: number, y: number) => Range | null;
  };
  if (typeof doc.caretPositionFromPoint === "function") {
    const position = doc.caretPositionFromPoint(x, y);
    if (position) return { node: position.offsetNode, offset: position.offset };
  }
  if (typeof doc.caretRangeFromPoint === "function") {
    const range = doc.caretRangeFromPoint(x, y);
    if (range) return { node: range.startContainer, offset: range.startOffset };
  }
  return null;
}

interface Grapheme {
  index: number;
  text: string;
}

function graphemeAt(data: string, index: number): Grapheme {
  const Segmenter = (Intl as unknown as { Segmenter?: typeof Intl.Segmenter }).Segmenter;
  if (typeof Segmenter === "function") {
    const segmenter = new Segmenter();
    for (const segment of segmenter.segment(data)) {
      if (index >= segment.index && index < segment.index + segment.segment.length) {
        return { index: segment.index, text: segment.segment };
      }
    }
  }
  // Fallback for engines without Intl.Segmenter: keep surrogate pairs whole.
  const code = data.codePointAt(index);
  const length = code !== undefined && code > 0xffff ? 2 : 1;
  return { index, text: data.slice(index, index + length) };
}

function rangeHasPoint(range: Range, x: number, y: number): boolean {
  if (typeof range.getBoundingClientRect !== "function") return true;
  const rect = range.getBoundingClientRect();
  if (rect === null) return true;
  if (rect.width === 0 && rect.height === 0 && rect.left === 0 && rect.top === 0) return true;
  return x >= rect.left - 1 && x <= rect.right + 1 && y >= rect.top - 1 && y <= rect.bottom + 1;
}

/**
 * Resolves the single character (grapheme) at a viewport point inside `root`.
 * `caretPositionFromPoint` / `caretRangeFromPoint` returns a boundary between
 * glyphs, so both sides of that boundary are tried and kept only when the
 * point lies inside the glyph's box.
 */
export function characterRangeAt(x: number, y: number, root: HTMLElement): Range | null {
  const hit = caretAt(x, y);
  if (hit === null) return null;
  if (hit.node.nodeType !== Node.TEXT_NODE || !root.contains(hit.node)) return null;
  const data = (hit.node as Text).data;
  for (const offset of [hit.offset, hit.offset - 1]) {
    if (offset < 0 || offset >= data.length) continue;
    const grapheme = graphemeAt(data, offset);
    const range = document.createRange();
    range.setStart(hit.node, grapheme.index);
    range.setEnd(hit.node, grapheme.index + grapheme.text.length);
    if (rangeHasPoint(range, x, y)) return range;
  }
  return null;
}

function selectRange(range: Range): void {
  if (typeof window === "undefined" || typeof window.getSelection !== "function") return;
  const selection = window.getSelection();
  if (selection === null) return;
  try {
    selection.removeAllRanges();
    selection.addRange(range);
  } catch {
    // A range whose nodes were removed cannot be selected; the caller retries.
  }
}

function selectContents(element: Element): Range | null {
  if (typeof document === "undefined") return null;
  try {
    const range = document.createRange();
    range.selectNodeContents(element);
    selectRange(range);
    return range;
  } catch {
    return null;
  }
}

function preselectTarget(entry: TextSelectionEntry): Element {
  const { textRoot, paragraph } = entry;
  if (paragraph && textRoot.contains(paragraph)) return paragraph;
  return textRoot.querySelector("p, li, h1, h2, h3, h4, h5, h6") ?? textRoot;
}

function clearSelection(): void {
  if (typeof window === "undefined" || typeof window.getSelection !== "function") return;
  try {
    window.getSelection()?.removeAllRanges();
  } catch {
    // An already-removed selection is already clear.
  }
}

export const TEXT_SELECTION_RECEIPT_MS = 1600;

export function createTextSelectionController(): TextSelectionController {
  const [active, setActive] = createSignal<{ messageId: string } | null>(null);
  const [step, setStep] = createSignal<TextSelectionStep>(0);
  const [copyState, setCopyState] = createSignal<TextSelectionCopyState>("idle");
  const [announcement, setAnnouncement] = createSignal("");
  const [receipt, setReceipt] = createSignal("");
  const [selectionVersion, setSelectionVersion] = createSignal(0);

  let entry: TextSelectionEntry | null = null;
  let firstRange: Range | null = null;
  let failedText = "";
  let copyRequest = 0;
  let receiptTimer: ReturnType<typeof setTimeout> | null = null;
  let disposed = false;

  function clearReceiptTimer(): void {
    if (receiptTimer !== null) {
      clearTimeout(receiptTimer);
      receiptTimer = null;
    }
  }

  function showReceipt(text: string): void {
    clearReceiptTimer();
    setReceipt(text);
    receiptTimer = setTimeout(() => {
      receiptTimer = null;
      if (!disposed) setReceipt("");
    }, TEXT_SELECTION_RECEIPT_MS);
  }

  const canCopy = createMemo(() => {
    active();
    selectionVersion();
    const current = entry;
    if (current === null || step() !== 0) return false;
    return selectedTextWithin(current.textRoot) !== "";
  });

  const adjustLabel = () => {
    switch (step()) {
      case 1:
        return t("chat.selection.firstChar");
      case 2:
        return t("chat.selection.lastChar");
      default:
        return t("chat.selection.adjust");
    }
  };

  const copyLabel = () =>
    copyState() === "failed" ? t("chat.selection.retryCopy") : t("chat.selection.copySelected");

  function bumpSelection(): void {
    setSelectionVersion((value) => value + 1);
    const current = entry;
    if (current !== null && copyState() === "failed") {
      const part = selectedTextWithin(current.textRoot);
      if (part !== failedText) {
        setCopyState("idle");
        failedText = "";
      }
    }
  }

  function onSelectionChange(): void {
    bumpSelection();
  }

  function onCopyEvent(): void {
    const current = entry;
    if (current === null) return;
    if (selectedTextWithin(current.textRoot) === "") return;
    setTimeout(() => {
      if (disposed || entry !== current) return;
      setAnnouncement(t("chat.selection.copied"));
      end({ restoreFocus: true });
    }, 0);
  }

  function onKeyDown(event: KeyboardEvent): void {
    if (entry === null) return;
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    end({ restoreFocus: true });
  }

  function onPointerDown(event: PointerEvent): void {
    const current = entry;
    if (current === null) return;
    const target = event.target instanceof Element ? event.target : null;
    if (target === null) return;
    if (target.closest("[data-selection-bar]") !== null) return;
    if (current.textRoot.contains(target)) return;
    end({ restoreFocus: false });
  }

  function anchoredRange(first: Range, second: Range): Range {
    const firstIsEarlier = first.compareBoundaryPoints(Range.START_TO_START, second) <= 0;
    const start = firstIsEarlier ? first : second;
    const end = firstIsEarlier ? second : first;
    const range = document.createRange();
    range.setStart(start.startContainer, start.startOffset);
    range.setEnd(end.endContainer, end.endOffset);
    return range;
  }

  function onClick(event: MouseEvent): void {
    const current = entry;
    if (current === null || step() === 0) return;
    const target = event.target instanceof Element ? event.target : null;
    if (target === null || !current.textRoot.contains(target)) return;
    const range = characterRangeAt(event.clientX, event.clientY, current.textRoot);
    if (range === null) return;
    event.preventDefault();
    event.stopPropagation();
    if (step() === 1) {
      firstRange = range.cloneRange();
      setStep(2);
      selectRange(range);
      setAnnouncement(t("chat.selection.tapLast"));
      bumpSelection();
      return;
    }
    const first = firstRange;
    if (first === null) {
      setStep(1);
      return;
    }
    const selected = anchoredRange(first, range);
    selectRange(selected);
    firstRange = null;
    setStep(0);
    setCopyState("idle");
    failedText = "";
    setAnnouncement(t("chat.selection.rangeReady"));
    bumpSelection();
  }

  function attachListeners(): void {
    document.addEventListener("selectionchange", onSelectionChange);
    document.addEventListener("copy", onCopyEvent);
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("click", onClick, true);
  }

  function detachListeners(): void {
    document.removeEventListener("selectionchange", onSelectionChange);
    document.removeEventListener("copy", onCopyEvent);
    document.removeEventListener("keydown", onKeyDown, true);
    document.removeEventListener("pointerdown", onPointerDown, true);
    document.removeEventListener("click", onClick, true);
  }

  function begin(next: TextSelectionEntry): void {
    if (disposed) return;
    if (entry !== null) end({ restoreFocus: false });
    entry = next;
    firstRange = null;
    failedText = "";
    copyRequest += 1;
    next.root.setAttribute(SELECTING_ATTRIBUTE, "true");
    setActive({ messageId: next.messageId });
    setStep(0);
    setCopyState("idle");
    attachListeners();
    selectContents(preselectTarget(next));
    setAnnouncement(t("chat.selection.entered"));
    bumpSelection();
  }

  function end(options: { restoreFocus?: boolean } = {}): void {
    const current = entry;
    if (current === null) return;
    entry = null;
    firstRange = null;
    failedText = "";
    copyRequest += 1;
    detachListeners();
    current.root.removeAttribute(SELECTING_ATTRIBUTE);
    clearSelection();
    setActive(null);
    setStep(0);
    setCopyState("idle");
    setSelectionVersion((value) => value + 1);
    if (options.restoreFocus !== false) {
      const target = current.restoreFocus?.();
      if (target?.isConnected) target.focus({ preventScroll: true });
    }
  }

  function toggleAdjust(): void {
    if (entry === null) return;
    if (step() === 0) {
      firstRange = null;
      setStep(1);
      setCopyState("idle");
      setAnnouncement(t("chat.selection.tapFirst"));
      return;
    }
    firstRange = null;
    setStep(0);
    setAnnouncement(t("chat.selection.adjustCanceled"));
    bumpSelection();
  }

  async function copySelected(): Promise<void> {
    const current = entry;
    if (current === null || step() !== 0) return;
    const text = selectedTextWithin(current.textRoot);
    if (text === "") return;
    const request = ++copyRequest;
    try {
      const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
      if (!clipboard || typeof clipboard.writeText !== "function") {
        throw new Error("clipboard unavailable");
      }
      await clipboard.writeText(text);
    } catch {
      if (disposed || request !== copyRequest || entry !== current) return;
      failedText = text;
      setCopyState("failed");
      setAnnouncement(t("chat.selection.copyFailed"));
      return;
    }
    if (disposed || request !== copyRequest || entry !== current) return;
    setCopyState("copied");
    setAnnouncement(t("chat.selection.copied"));
    showReceipt(t("chat.selection.copied"));
    end({ restoreFocus: true });
  }

  function dispose(): void {
    if (disposed) return;
    disposed = true;
    const current = entry;
    entry = null;
    firstRange = null;
    detachListeners();
    if (current !== null) current.root.removeAttribute(SELECTING_ATTRIBUTE);
    clearSelection();
    clearReceiptTimer();
  }

  onCleanup(dispose);

  return {
    active,
    step,
    copyState,
    announcement,
    receipt,
    adjustLabel,
    adjustPressed: () => step() !== 0,
    copyLabel,
    canCopy,
    begin,
    end,
    toggleAdjust,
    copySelected,
    dispose,
  };
}
