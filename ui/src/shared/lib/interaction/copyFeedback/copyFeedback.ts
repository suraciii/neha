import { type Accessor, createSignal, onCleanup } from "solid-js";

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
  // Selecting the transient field moves focus; it returns to where it was so a
  // keyboard user stays on the copy control.
  const focused = document.activeElement;
  const field = document.createElement("textarea");
  field.value = text;
  field.setAttribute("readonly", "");
  field.style.position = "fixed";
  field.style.left = "-9999px";
  try {
    document.body.appendChild(field);
    field.select();
    return exec("copy");
  } catch {
    return false;
  } finally {
    field.remove();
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
