import { type Accessor, createSignal, onCleanup } from "solid-js";

import { keyboardHolder } from "../focusTrap";

export type CopyState = "idle" | "working" | "copied" | "failed";

export const COPY_FEEDBACK_RESET_MS = 1800;

export interface CopyFeedbackOptions {
  /** Auto-reset delay in ms after copying (default 1800; 0 disables auto-reset). */
  resetMs?: number;
  /** Whether a failed state also auto-resets after resetMs (default true). */
  resetOnFail?: boolean;
  /** Optional element to focus and select when clipboard access fails. */
  fallbackElement?: () => HTMLElement | null | undefined;
  /** Optional callback invoked when a copy settles without being cancelled. */
  onResult?: (outcome: "copied" | "failed") => void;
}

export interface CopyFeedback {
  state: Accessor<CopyState>;
  copy: (text: string) => Promise<"copied" | "failed" | "cancelled">;
  /** Writes rich text and clean plain text together; falls back to plain text. */
  copyRich: (html: string, plain: string) => Promise<"copied" | "failed" | "cancelled">;
  reset: () => void;
}

/**
 * Writes text through the deprecated synchronous copy command. It is the only
 * clipboard write on an insecure origin (a LAN `http://` address omits
 * `navigator.clipboard` entirely) and the one that still lands when the async
 * API refuses the page. The transient activation of the click that started the
 * copy is what authorizes it, so it runs before any await on that path.
 * @param text - the exact text to place on the clipboard.
 * @returns true only when the browser reported an accepted copy.
 */
function writeWithCopyCommand(text: string): boolean {
  // `execCommand` is deprecated and deliberately retained: no other API writes
  // the clipboard on an insecure origin.
  const exec =
    typeof document.execCommand === "function" ? document.execCommand.bind(document) : undefined;
  if (exec === undefined) return false;
  const focused = document.activeElement;
  const field = document.createElement("textarea");
  field.value = text;
  field.setAttribute("readonly", "");
  // No `aria-hidden` here: the field is focused for the selection, and hiding a
  // focused element is an `aria-hidden-focus` violation. It is removed in the
  // same task and never enters the tab order, so it is not exposed as a stop;
  // each control announces its own result through its live region.
  field.setAttribute("tabindex", "-1");
  field.style.position = "fixed";
  field.style.left = "-9999px";
  // A surface that holds the keyboard (every dialog, through `holdFocusIn`)
  // pulls focus back the moment it leaves its panel, and Chromium applies a
  // text control's selection only while that control holds focus. A field
  // appended to the body would therefore lose both, and the command would
  // report an accepted copy while copying nothing. Placing the field beside
  // the focused control keeps it inside that surface, so the selection the
  // command reads is the one this function just made.
  // A control that disables itself while it awaits its text leaves the document
  // body focused, so the surface itself is the fallback host there.
  const anchor = focused instanceof HTMLElement && focused !== document.body ? focused : undefined;
  const host = anchor?.parentElement ?? keyboardHolder() ?? document.body;
  // The reader's own selection is not this copy's to consume: it comes back
  // untouched whether the command runs or the write fails.
  const selection = window.getSelection();
  const kept: Range[] = [];
  if (selection !== null) {
    for (let index = 0; index < selection.rangeCount; index += 1) {
      kept.push(selection.getRangeAt(index));
    }
  }
  try {
    host.appendChild(field);
    field.select();
    // A handler that still moved focus away leaves no selection to copy while
    // the command keeps answering true. Report that as a failure so the control
    // never claims a copy that did not happen.
    if (document.activeElement !== field) return false;
    return exec("copy");
  } catch {
    return false;
  } finally {
    field.remove();
    try {
      if (selection !== null) {
        selection.removeAllRanges();
        for (const range of kept) selection.addRange(range);
      }
    } catch {
      // A selection whose nodes were removed cannot be restored; the copy stands.
    }
    if (focused instanceof HTMLElement) focused.focus({ preventScroll: true });
  }
}

/**
 * Writes plain text through the async Clipboard API, then through the copy
 * command when that API is missing (an insecure origin) or refuses the write
 * (a denied clipboard permission).
 * @param text - the exact text to place on the clipboard.
 */
async function writePlainClipboard(text: string): Promise<void> {
  const clipboard = navigator.clipboard;
  if (typeof clipboard?.writeText === "function") {
    try {
      await clipboard.writeText(text);
      return;
    } catch {
      // A denied async write can still land through the copy command below.
    }
  }
  if (!writeWithCopyCommand(text)) throw new Error("clipboard unavailable");
}

// Both MIME forms through the async clipboard API when the client supports it.
// A browser without ClipboardItem or clipboard.write keeps the plain-text path,
// and a refused rich write retries the plain text so the copy still lands.
async function writeRichClipboard(html: string, plain: string): Promise<void> {
  const clipboard = navigator.clipboard;
  const Item = (globalThis as { ClipboardItem?: typeof ClipboardItem }).ClipboardItem;
  if (typeof Item === "function" && typeof clipboard?.write === "function") {
    try {
      await clipboard.write([
        new Item({
          "text/html": new Blob([html], { type: "text/html" }),
          "text/plain": new Blob([plain], { type: "text/plain" }),
        }),
      ]);
      return;
    } catch {
      // A browser that refuses rich clipboard data still gets the clean text.
    }
  }
  await writePlainClipboard(plain);
}

/**
 * Selects the contents of a code block or form input so keyboard copy remains
 * a complete fallback when clipboard access is unavailable or denied.
 */
export function selectElementText(element: HTMLElement | null | undefined): void {
  if (!element) return;
  try {
    if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
      element.focus();
      element.select();
      return;
    }
    if (element.tabIndex >= 0) element.focus();
    const selection = window.getSelection();
    if (!selection) return;
    const range = document.createRange();
    range.selectNodeContents(element);
    selection.removeAllRanges();
    selection.addRange(range);
  } catch {
    // Environments without a usable Selection still leave the text visible.
  }
}

/**
 * Shared clipboard-copy feedback controller: guards against stale async
 * completions and unmount races, auto-resets back to idle, and optionally
 * selects a fallback element when clipboard access fails.
 */
export function createCopyFeedback(options: CopyFeedbackOptions = {}): CopyFeedback {
  const [state, setState] = createSignal<CopyState>("idle");
  const resetMs = options.resetMs ?? COPY_FEEDBACK_RESET_MS;
  const resetOnFail = options.resetOnFail ?? true;
  let requestId = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;

  function clearTimer() {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  }

  function reset() {
    requestId += 1;
    clearTimer();
    if (!disposed) setState("idle");
  }

  onCleanup(() => {
    disposed = true;
    requestId += 1;
    clearTimer();
  });

  async function run(write: () => Promise<void>): Promise<"copied" | "failed" | "cancelled"> {
    if (disposed) return "cancelled";
    const request = ++requestId;
    clearTimer();
    setState("working");
    let outcome: "copied" | "failed";
    try {
      await write();
      if (disposed || request !== requestId) return "cancelled";
      outcome = "copied";
      setState("copied");
    } catch {
      if (disposed || request !== requestId) return "cancelled";
      outcome = "failed";
      setState("failed");
      selectElementText(options.fallbackElement?.());
    }
    options.onResult?.(outcome);
    if (disposed || request !== requestId) return outcome;
    if (resetMs > 0 && (outcome === "copied" || resetOnFail)) {
      timer = setTimeout(() => {
        timer = undefined;
        if (!disposed && request === requestId) setState("idle");
      }, resetMs);
    }
    return outcome;
  }

  const copy = (text: string) => run(() => writePlainClipboard(text));

  const copyRich = (html: string, plain: string) => run(() => writeRichClipboard(html, plain));

  return { state, copy, copyRich, reset };
}
