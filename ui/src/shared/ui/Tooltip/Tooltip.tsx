import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, onCleanup } from "solid-js";

import { shortcutLayerCount } from "@/shared/lib/interaction";
import Popover from "@/shared/ui/Popover";
import "./Tooltip.css";

const DEFAULT_DELAY_MS = 350;
const FOCUSABLE = "button, a[href], input, select, textarea, [tabindex]";
const NAV_KEYS = new Set(["Tab", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"]);

// Track whether the most recent user interaction was keyboard navigation.
// Programmatic `.focus()` (such as a dialog focusing its Close button on open)
// must not pop an unexpected tooltip or intercept the user's Escape press.
let keyboardNavActive = false;
let modalityListenersAttached = false;

function ensureModalityTracking(): void {
  if (modalityListenersAttached || typeof document === "undefined") return;
  modalityListenersAttached = true;
  document.addEventListener(
    "keydown",
    (event) => {
      keyboardNavActive = NAV_KEYS.has(event.key);
    },
    true,
  );
  const clearNav = () => {
    keyboardNavActive = false;
  };
  document.addEventListener("pointerdown", clearNav, true);
  document.addEventListener("mousedown", clearNav, true);
  document.addEventListener("touchstart", clearNav, true);
}

/** Test helper: reset tracked keyboard-navigation modality between tests. */
export function resetTooltipModality(): void {
  keyboardNavActive = false;
}

function isCoarsePointer(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    (window.matchMedia("(hover: none)").matches || window.matchMedia("(pointer: coarse)").matches)
  );
}

export interface UseTooltipOptions {
  /** Short text shown inside the tooltip; empty/undefined keeps it closed. */
  content: () => string | undefined;
  /** Element the popover anchors to and optionally describes. */
  anchor: () => HTMLElement | undefined;
  /** Hover delay in milliseconds (default 350); keyboard focus opens at once. */
  delay?: () => number | undefined;
  /** Suppress opening and close an active tooltip when true. */
  disabled?: () => boolean;
  /**
   * Link the anchor with `aria-describedby` while open (default true).
   * Pass false when the tooltip only repeats the trigger's own `aria-label`
   * so screen readers do not announce the same label twice.
   */
  describe?: () => boolean;
  /**
   * When true, focus only opens the tooltip after keyboard navigation (Tab /
   * Arrow / Home / End) so programmatic `.focus()` on modal open or focus
   * restoration never flashes a spurious tooltip or swallows Escape.
   */
  keyboardFocusOnly?: boolean;
}

export interface TooltipController {
  open: () => boolean;
  tooltipId: string;
  onMouseEnter: () => void;
  onMouseLeave: () => void;
  onPointerDown: () => void;
  onFocusIn: () => void;
  onFocusOut: () => void;
  hide: () => void;
}

// Shared tooltip state machine without any wrapper DOM node: callers such as
// IconButton attach the returned handlers directly to their own button or link
// ref so flex/grid layout and parent selectors stay intact.
export function useTooltip(options: UseTooltipOptions): TooltipController {
  ensureModalityTracking();
  const tooltipId = `tooltip-${createUniqueId()}`;
  const [open, setOpen] = createSignal(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let suppressTimer: ReturnType<typeof setTimeout> | undefined;
  let focused = false;
  let suppressNextFocus = false;
  let disabledSnapshot = false;
  let delaySnapshot = DEFAULT_DELAY_MS;

  function clearTimer(): void {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  }

  function clearSuppressTimer(): void {
    if (suppressTimer !== undefined) {
      clearTimeout(suppressTimer);
      suppressTimer = undefined;
    }
  }

  function show(): void {
    if (disabledSnapshot) return;
    clearTimer();
    setOpen(true);
  }

  function showAfterDelay(): void {
    if (disabledSnapshot || isCoarsePointer()) return;
    clearTimer();
    if (delaySnapshot <= 0) {
      setOpen(true);
      return;
    }
    timer = setTimeout(() => {
      timer = undefined;
      if (!disabledSnapshot) setOpen(true);
    }, delaySnapshot);
  }

  function hide(): void {
    clearTimer();
    setOpen(false);
  }

  function onMouseLeave(): void {
    clearTimer();
    if (!focused) setOpen(false);
  }

  function onPointerDown(): void {
    suppressNextFocus = true;
    clearSuppressTimer();
    // On browsers where clicking a button does not move focus (e.g. macOS
    // Safari/Firefox) or when the user drags off before release, clear the
    // transient flag after the pointer turn so the next keyboard Tab is never
    // swallowed.
    suppressTimer = setTimeout(() => {
      suppressTimer = undefined;
      suppressNextFocus = false;
    }, 0);
    hide();
  }

  function onFocusIn(): void {
    if (suppressNextFocus) {
      suppressNextFocus = false;
      clearSuppressTimer();
      return;
    }
    if (options.keyboardFocusOnly && !keyboardNavActive) {
      return;
    }
    focused = true;
    show();
  }

  function onFocusOut(): void {
    focused = false;
    suppressNextFocus = false;
    clearSuppressTimer();
    hide();
  }

  // Track reactive option snapshots inside a normal effect so synchronous
  // focus events fired from onSettled never lazily evaluate prop memos inside
  // a forbidden Solid 2 scope.
  createEffect(
    () =>
      [
        Boolean(options.disabled?.()) || !options.content()?.trim(),
        options.delay?.() ?? DEFAULT_DELAY_MS,
      ] as const,
    ([disabled, delay]) => {
      disabledSnapshot = disabled;
      delaySnapshot = delay;
      if (disabled) hide();
    },
  );

  onCleanup(() => {
    clearTimer();
    clearSuppressTimer();
  });

  // The description belongs on the focusable trigger, not on any wrapper.
  // Existing descriptions (a Field hint or error, for example) stay in place:
  // the tooltip appends its id on open and removes only its own id on close.
  createEffect(
    () => (open() && (options.describe?.() ?? true) ? options.anchor() : undefined),
    (target) => {
      if (!target) return;
      const tokens = (target.getAttribute("aria-describedby") ?? "")
        .split(/\s+/)
        .filter((token) => token.length > 0);
      const describedBy = tokens.includes(tooltipId) ? tokens : [...tokens, tooltipId];
      target.setAttribute("aria-describedby", describedBy.join(" "));
      return () => {
        const current = target.getAttribute("aria-describedby");
        if (current === null) return;
        const kept = current
          .split(/\s+/)
          .filter((token) => token.length > 0 && token !== tooltipId);
        if (kept.length > 0) target.setAttribute("aria-describedby", kept.join(" "));
        else target.removeAttribute("aria-describedby");
      };
    },
  );

  // Escape dismisses the tooltip wherever the keyboard is, including a hover
  // tooltip whose trigger never took focus. When a dialog or popover owns the
  // shortcut stack, hide the tooltip without swallowing Escape so the modal
  // still closes on the first press.
  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      const onKeyDown = (event: KeyboardEvent): void => {
        if (event.key !== "Escape" || event.defaultPrevented) return;
        if (shortcutLayerCount() === 0) {
          event.preventDefault();
          event.stopPropagation();
        }
        hide();
      };
      document.addEventListener("keydown", onKeyDown, true);
      return () => document.removeEventListener("keydown", onKeyDown, true);
    },
  );

  return {
    open,
    tooltipId,
    onMouseEnter: showAfterDelay,
    onMouseLeave,
    onPointerDown,
    onFocusIn,
    onFocusOut,
    hide,
  };
}

export function TooltipPopover(props: {
  anchor: HTMLElement | undefined;
  open: boolean;
  tooltipId: string;
  content: string | undefined;
  onClose: () => void;
  preferAbove?: boolean;
}) {
  return (
    <Popover
      anchor={props.anchor}
      open={props.open && Boolean(props.content)}
      onClose={props.onClose}
      escapeLayer={false}
      align="start"
      placement={props.preferAbove ? "above-if-fits" : "below"}
      maxWidth={280}
      class="tooltip-popover"
    >
      <div role="tooltip" id={props.tooltipId} class="tooltip">
        {props.content}
      </div>
    </Popover>
  );
}

export interface TooltipProps {
  /** The short note the tooltip shows and describes its trigger with. */
  content: string;
  /** The single trigger control the tooltip belongs to. */
  children: JSX.Element;
  /** Hover delay in milliseconds (default 350); keyboard focus opens at once. */
  delay?: number;
  disabled?: boolean;
  /** Link the trigger via aria-describedby while open (default true). */
  describe?: boolean;
  class?: string;
}

// A quiet descriptive tooltip: hover opens it after a short delay while
// keyboard focus opens it at once, Escape closes it, and it never takes focus
// from its trigger. The trigger points at the tooltip with aria-describedby
// while the tooltip is in the document, and the portaled surface floats above
// the page without animating, so reduced-motion readers see the same calm
// result. The tooltip's own content is not interactive.
export default function Tooltip(props: TooltipProps) {
  const [wrapper, setWrapper] = createSignal<HTMLSpanElement>();
  // The trigger is resolved after mount, so its ref has received its children.
  const trigger = () => wrapper()?.querySelector<HTMLElement>(FOCUSABLE) ?? wrapper();
  const controller = useTooltip({
    content: () => props.content,
    anchor: trigger,
    delay: () => props.delay,
    disabled: () => Boolean(props.disabled),
    describe: () => props.describe ?? true,
  });

  return (
    <>
      {/* biome-ignore lint/a11y/noStaticElementInteractions: the wrapper only listens for hover and focus bubbling from its trigger; the trigger itself is the interactive control. */}
      <span
        ref={setWrapper}
        class={["tooltip-anchor", props.class ?? ""].filter(Boolean).join(" ")}
        onMouseEnter={controller.onMouseEnter}
        onMouseLeave={controller.onMouseLeave}
        onPointerDown={controller.onPointerDown}
        onFocusIn={controller.onFocusIn}
        onFocusOut={controller.onFocusOut}
      >
        {props.children}
      </span>
      <TooltipPopover
        anchor={trigger()}
        open={controller.open()}
        tooltipId={controller.tooltipId}
        content={props.content}
        onClose={controller.hide}
      />
    </>
  );
}
