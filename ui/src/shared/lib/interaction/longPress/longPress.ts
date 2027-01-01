// The one touch long-press recognizer the Chat surfaces share.
//
// A finger claims one body target on `pointerdown`, waits for the short
// feedback beat, and opens the action sheet at the hold threshold while the
// finger is still down. The recognizer owns only timing, drift, cancellation,
// the brief selection lock, and the trailing compatibility events; what a
// long press means (which message, which sheet) belongs to the caller.

export const LONG_PRESS_FEEDBACK_MS = 180;
export const LONG_PRESS_HOLD_MS = 450;
export const LONG_PRESS_DRIFT_PX = 8;
export const LONG_PRESS_VIBRATE_MS = 12;
export const LONG_PRESS_TRAILING_CLICK_MS = 650;
export const LONG_PRESS_TRAILING_CLICK_RADIUS_PX = 24;

export const LONG_PRESS_LOCK_ATTRIBUTE = "data-hold-lock";
export const LONG_PRESS_HOLDING_ATTRIBUTE = "data-holding";

const EDITABLE_SELECTOR =
  "input, textarea, select, [contenteditable='true'], [contenteditable=''], [contenteditable='plaintext-only']";

// Content that owns its own touch gesture: links, quotes and screen sources,
// files and delivery cards, code and tables, topic rows, and controls. The
// message body, paragraphs, lists, and blank bubble space stay eligible.
export const LONG_PRESS_YIELD_SELECTOR = [
  "a[href]",
  "button",
  "input",
  "textarea",
  "select",
  "label",
  "[contenteditable='true']",
  "[contenteditable='']",
  "[contenteditable='plaintext-only']",
  "[role='button']",
  "[role='link']",
  "img",
  "picture",
  "video",
  "audio",
  "pre",
  "code",
  "table",
  "blockquote",
  ".chat__sent-quote",
  ".chat__screen-context",
  ".chat__source-channel",
  ".chat__automation",
  ".chat__handoff",
  ".message-files",
  ".message-image",
  ".file-card",
  ".file-card-row",
  ".md-code",
  ".md-table",
  ".md-visual",
  ".result",
  ".view-card",
  ".action-bar",
  ".task-ref-card",
  ".invitation-card",
  ".widget-card",
  ".app-card",
  ".page-card",
  ".approval",
  ".question",
  ".bot-template-card",
  ".skill-save-card",
  ".created-bot",
  ".group-thread-root",
  ".chat__message-trigger",
  ".chat__bubble-sheet-trigger",
]
  .map((selector) => selector.trim())
  .join(", ");

export interface LongPressTarget {
  // The element that receives the lock and pressed feedback attributes.
  element: HTMLElement;
  // The actual child under the finger, for deciding the preselect paragraph.
  eventTarget: Element;
  // The paragraph or list item under the finger, when the caller can name one.
  paragraph: Element | null;
}

export interface LongPressOptions {
  feedbackMs?: number;
  holdMs?: number;
  driftPx?: number;
  trailingClickMs?: number;
  trailingClickRadiusPx?: number;
  // Resolves the body target under the pointer, or null when the surface does
  // not claim this touch.
  resolve: (event: PointerEvent) => LongPressTarget | null;
  // Opens the caller's sheet. Called while the finger is still down.
  onTrigger: (target: LongPressTarget, event: PointerEvent | null) => void;
  // Called once the pressed feedback starts (at the feedback threshold).
  onPress?: (target: LongPressTarget) => void;
  onCancel?: (target: LongPressTarget) => void;
  // Returns true while another surface (a sheet, picking, selection mode, or
  // an active composer) owns the touch.
  isBlocked?: () => boolean;
  // Extra yielding beyond the shared content rules.
  isYielded?: (event: Event, target: LongPressTarget) => boolean;
  now?: () => number;
  vibrate?: () => void;
}

export interface LongPressController {
  cancel: () => void;
  dispose: () => void;
}

interface ActiveHold {
  pointerId: number;
  x: number;
  y: number;
  startedAt: number;
  target: LongPressTarget;
  feedbackTimer: ReturnType<typeof setTimeout> | null;
  holdTimer: ReturnType<typeof setTimeout> | null;
}

interface ConsumedRelease {
  pointerId: number;
  x: number;
  y: number;
  until: number;
}

function elementOf(target: EventTarget | null): Element | null {
  if (target instanceof Element) return target;
  if (target instanceof Node) return target.parentElement;
  return null;
}

function defaultNow(): number {
  return typeof performance !== "undefined" && typeof performance.now === "function"
    ? performance.now()
    : Date.now();
}

function defaultVibrate(): void {
  if (typeof navigator === "undefined") return;
  const vibrate = (navigator as unknown as { vibrate?: (pattern: number) => boolean }).vibrate;
  if (typeof vibrate !== "function") return;
  try {
    vibrate.call(navigator, LONG_PRESS_VIBRATE_MS);
  } catch {
    // Vibration is optional confirmation; a browser may refuse it.
  }
}

/** Whether the touched element or the focused control takes typed text. */
export function isEditingElement(
  target: EventTarget | null,
  active: Element | null = typeof document === "undefined" ? null : document.activeElement,
): boolean {
  const element = elementOf(target);
  if (element?.closest(EDITABLE_SELECTOR)) return true;
  if (
    active !== null &&
    (active.matches(EDITABLE_SELECTOR) || (active as HTMLElement).isContentEditable === true)
  ) {
    return true;
  }
  return false;
}

/** Whether a non-empty page selection already owns the gesture. */
export function hasNonEmptySelection(): boolean {
  if (typeof window === "undefined" || typeof window.getSelection !== "function") return false;
  const selection = window.getSelection();
  if (selection === null || selection.rangeCount === 0) return false;
  if (selection.isCollapsed) return false;
  return selection.toString().trim() !== "";
}

/** Whether a touch landing on this event belongs to the content, not the message. */
export function shouldYieldLongPress(
  event: Event,
  root?: Element | null,
  options: { allowInsideLink?: boolean; allowInsideCode?: boolean } = {},
): boolean {
  const target = elementOf(event.target);
  if (target !== null) {
    if (target.closest(EDITABLE_SELECTOR) !== null) return true;
    const yielded = target.closest(LONG_PRESS_YIELD_SELECTOR);
    if (yielded !== null) {
      if (options.allowInsideLink === true && yielded.matches("a[href]")) {
        // The caller opts into links for a non-gesture context; not used here.
      } else if (options.allowInsideCode === true && yielded.matches("pre, code")) {
        // The caller opts into code for a non-gesture context; not used here.
      } else if (root == null || root.contains(yielded) || yielded.contains(root)) {
        return true;
      }
    }
  }
  return hasNonEmptySelection();
}

/**
 * Installs the touch long-press recognizer on the document while its owner is
 * mounted. Returns a controller that can cancel an in-flight hold or remove
 * every listener.
 */
export function attachLongPress(options: LongPressOptions): LongPressController {
  if (typeof document === "undefined") return { cancel: () => {}, dispose: () => {} };

  const feedbackMs = options.feedbackMs ?? LONG_PRESS_FEEDBACK_MS;
  const holdMs = options.holdMs ?? LONG_PRESS_HOLD_MS;
  const driftPx = options.driftPx ?? LONG_PRESS_DRIFT_PX;
  const trailingClickMs = options.trailingClickMs ?? LONG_PRESS_TRAILING_CLICK_MS;
  const trailingRadius = options.trailingClickRadiusPx ?? LONG_PRESS_TRAILING_CLICK_RADIUS_PX;
  const now = options.now ?? defaultNow;
  const vibrate = options.vibrate ?? defaultVibrate;

  let active: ActiveHold | null = null;
  let consumed: ConsumedRelease | null = null;
  let composing = false;

  function releaseAttributes(element: HTMLElement): void {
    element.removeAttribute(LONG_PRESS_LOCK_ATTRIBUTE);
    element.removeAttribute(LONG_PRESS_HOLDING_ATTRIBUTE);
  }

  function clearTimers(hold: ActiveHold): void {
    if (hold.feedbackTimer !== null) {
      clearTimeout(hold.feedbackTimer);
      hold.feedbackTimer = null;
    }
    if (hold.holdTimer !== null) {
      clearTimeout(hold.holdTimer);
      hold.holdTimer = null;
    }
  }

  function cancelActive(notify = true): void {
    const hold = active;
    if (hold === null) return;
    active = null;
    clearTimers(hold);
    releaseAttributes(hold.target.element);
    if (notify) options.onCancel?.(hold.target);
  }

  function cancel(): void {
    cancelActive();
  }

  function commit(hold: ActiveHold, event: PointerEvent | null): void {
    if (active !== hold) return;
    if (!hold.target.element.isConnected) {
      cancelActive();
      return;
    }
    if (now() - hold.startedAt < holdMs) return;
    if (
      options.isBlocked?.() ||
      isEditingElement(hold.target.eventTarget) ||
      hasNonEmptySelection()
    ) {
      cancelActive();
      return;
    }
    active = null;
    clearTimers(hold);
    releaseAttributes(hold.target.element);
    consumed = {
      pointerId: hold.pointerId,
      x: hold.x,
      y: hold.y,
      until: Number.POSITIVE_INFINITY,
    };
    vibrate();
    options.onTrigger(hold.target, event);
  }

  function onPointerDown(event: PointerEvent): void {
    consumed = null;
    if (active !== null) cancelActive();
    if (event.pointerType !== "touch") return;
    if (event.isPrimary === false) return;
    if (typeof event.button === "number" && event.button !== 0) return;
    if (composing || options.isBlocked?.()) return;
    if (isEditingElement(event.target)) return;
    if (hasNonEmptySelection()) return;
    let target: LongPressTarget | null = null;
    try {
      target = options.resolve(event);
    } catch {
      target = null;
    }
    if (target === null) return;
    if (
      options.isYielded
        ? options.isYielded(event, target)
        : shouldYieldLongPress(event, target.element)
    ) {
      return;
    }
    const hold: ActiveHold = {
      pointerId: typeof event.pointerId === "number" ? event.pointerId : 0,
      x: event.clientX,
      y: event.clientY,
      startedAt: now(),
      target,
      feedbackTimer: null,
      holdTimer: null,
    };
    active = hold;
    target.element.setAttribute(LONG_PRESS_LOCK_ATTRIBUTE, "true");
    hold.feedbackTimer = setTimeout(() => {
      if (active !== hold) return;
      hold.feedbackTimer = null;
      hold.target.element.setAttribute(LONG_PRESS_HOLDING_ATTRIBUTE, "true");
      options.onPress?.(hold.target);
    }, feedbackMs);
    hold.holdTimer = setTimeout(() => {
      if (active !== hold) return;
      hold.holdTimer = null;
      commit(hold, null);
    }, holdMs);
  }

  function onPointerMove(event: PointerEvent): void {
    const hold = active;
    if (hold === null) return;
    if (event.pointerType !== "" && event.pointerType !== "touch") return;
    if (typeof event.pointerId === "number" && event.pointerId !== hold.pointerId) return;
    if (Math.hypot(event.clientX - hold.x, event.clientY - hold.y) > driftPx) cancelActive();
  }

  function onPointerUp(event: PointerEvent): void {
    const hold = active;
    if (
      hold !== null &&
      (typeof event.pointerId !== "number" || event.pointerId === hold.pointerId)
    ) {
      const distance = Math.hypot(event.clientX - hold.x, event.clientY - hold.y);
      if (now() - hold.startedAt >= holdMs && distance <= driftPx) {
        commit(hold, event);
      } else {
        cancelActive();
      }
    }
    if (
      consumed !== null &&
      (typeof event.pointerId !== "number" || event.pointerId === consumed.pointerId)
    ) {
      consumed.until = now() + trailingClickMs;
    }
  }

  function onPointerCancel(event: PointerEvent): void {
    const hold = active;
    if (
      hold !== null &&
      (typeof event.pointerId !== "number" || event.pointerId === hold.pointerId)
    ) {
      cancelActive();
    }
    // A browser-cancelled touch after the Sheet opened narrows the trailing
    // click/menu guard to the normal release window instead of Infinity.
    if (
      consumed !== null &&
      (typeof event.pointerId !== "number" || event.pointerId === consumed.pointerId)
    ) {
      consumed.until = now() + trailingClickMs;
    }
  }

  function matchesConsumedTouch(event: MouseEvent): boolean {
    return (
      consumed !== null &&
      now() < consumed.until &&
      Math.hypot(event.clientX - consumed.x, event.clientY - consumed.y) < trailingRadius
    );
  }

  function onContextMenu(event: MouseEvent): void {
    if (matchesConsumedTouch(event)) {
      event.preventDefault();
      return;
    }
    const hold = active;
    if (hold === null) return;
    const target = elementOf(event.target);
    if (target === null || !hold.target.element.contains(target)) return;
    if (shouldYieldLongPress(event, hold.target.element)) return;
    event.preventDefault();
  }

  function onMouseDown(event: MouseEvent): void {
    // Touch release can synthesize mousedown on the newly opened scrim.
    // Its default action blurs the Sheet before click. A real new press
    // already cleared `consumed` on pointerdown, even at the same point.
    if (event.button === 0 && Number.isFinite(consumed?.until) && matchesConsumedTouch(event)) {
      event.preventDefault();
    }
  }

  function onClick(event: MouseEvent): void {
    // A keyboard activation has no pointer coordinates; a pointer release does.
    if (event.detail === 0 && event.clientX === 0 && event.clientY === 0) return;
    if (!matchesConsumedTouch(event)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  }

  function onSelectionChange(): void {
    if (active !== null && hasNonEmptySelection()) cancelActive();
  }

  function onScroll(): void {
    if (active !== null) cancelActive();
  }

  function onKeyDown(): void {
    if (active !== null) cancelActive();
  }

  function onVisibilityChange(): void {
    if (document.hidden) cancelActive();
  }

  function onCompositionStart(): void {
    composing = true;
    if (active !== null) cancelActive();
  }

  function onCompositionEnd(): void {
    composing = false;
  }

  const capture = { capture: true } as const;
  const capturePassive = { capture: true, passive: true } as const;

  document.addEventListener("pointerdown", onPointerDown, capture);
  document.addEventListener("pointermove", onPointerMove, capturePassive);
  document.addEventListener("pointerup", onPointerUp, capture);
  document.addEventListener("pointercancel", onPointerCancel, capture);
  document.addEventListener("lostpointercapture", onPointerCancel, capture);
  document.addEventListener("contextmenu", onContextMenu, capture);
  document.addEventListener("mousedown", onMouseDown, capture);
  document.addEventListener("click", onClick, capture);
  document.addEventListener("scroll", onScroll, capturePassive);
  document.addEventListener("keydown", onKeyDown, capture);
  document.addEventListener("selectionchange", onSelectionChange);
  document.addEventListener("compositionstart", onCompositionStart, capture);
  document.addEventListener("compositionend", onCompositionEnd, capture);
  document.addEventListener("visibilitychange", onVisibilityChange);
  window.addEventListener("blur", cancel);
  window.addEventListener("pagehide", cancel);

  return {
    cancel,
    dispose() {
      cancelActive(false);
      consumed = null;
      document.removeEventListener("pointerdown", onPointerDown, capture);
      document.removeEventListener("pointermove", onPointerMove, capturePassive);
      document.removeEventListener("pointerup", onPointerUp, capture);
      document.removeEventListener("pointercancel", onPointerCancel, capture);
      document.removeEventListener("lostpointercapture", onPointerCancel, capture);
      document.removeEventListener("contextmenu", onContextMenu, capture);
      document.removeEventListener("mousedown", onMouseDown, capture);
      document.removeEventListener("click", onClick, capture);
      document.removeEventListener("scroll", onScroll, capturePassive);
      document.removeEventListener("keydown", onKeyDown, capture);
      document.removeEventListener("selectionchange", onSelectionChange);
      document.removeEventListener("compositionstart", onCompositionStart, capture);
      document.removeEventListener("compositionend", onCompositionEnd, capture);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      window.removeEventListener("blur", cancel);
      window.removeEventListener("pagehide", cancel);
    },
  };
}
