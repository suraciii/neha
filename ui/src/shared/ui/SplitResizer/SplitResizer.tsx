// One draggable vertical separator shared by the shell columns and docked
// right-hand workspace panes. Pointer events handle mouse, touch, and pen;
// keyboard arrows, Home/End, Enter, and Escape mirror every drag action.
import { createSignal, onSettled } from "solid-js";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./SplitResizer.css";

const STEP = 8;
const LARGE_STEP = 32;

export type SplitEdge = "start" | "end";

export interface SplitResizerProps {
  /** Which edge of the split the resized column sits on. */
  edge: SplitEdge;
  /** "seam" wraps in a zero-width flex item; "overlay" renders the strip directly. */
  mode?: "overlay" | "seam";
  class?: string;
  label: string;
  hint?: string;
  controls?: string;
  width: () => number;
  min: () => number;
  max: () => number;
  valueMin?: () => number;
  valueText?: (width: number) => string;
  onPreview: (raw: number | null) => void;
  onCommit: (width: number) => void;
  onReset: () => void;
  willClose?: () => boolean;
  onClose?: () => void;
  /** Optional custom move clamping/folding hook (used by the foldable Roster). */
  onDragMove?: (requested: number, state: { max: number; setMax: (next: number) => void }) => void;
  /** Optional custom keyboard handler; return true when the event was handled. */
  onKeyAction?: (event: KeyboardEvent) => boolean;
}

export default function SplitResizer(props: SplitResizerProps) {
  const [handle, setHandle] = createSignal<HTMLDivElement>();
  const [dragging, setDragging] = createSignal(false);
  const tip = useTooltip({
    content: () => props.hint,
    anchor: handle,
    disabled: () => dragging() || !props.hint,
    describe: () => true,
    keyboardFocusOnly: true,
  });
  let drag: {
    pointer: number;
    x: number;
    start: number;
    moved: boolean;
    max: number;
  } | null = null;

  const width = () => Math.round(props.width());
  const min = () => Math.round(props.min());
  const limit = () => Math.round(props.max());
  const valueMin = () => Math.round(props.valueMin ? props.valueMin() : min());

  function capture(pointer: number): void {
    try {
      handle()?.setPointerCapture(pointer);
    } catch {
      // A browser without pointer capture still receives the moves it targets.
    }
  }

  function release(pointer: number): void {
    try {
      if (handle()?.hasPointerCapture?.(pointer)) handle()?.releasePointerCapture(pointer);
    } catch {
      // The element may already be gone.
    }
  }

  function stop(commit: boolean): void {
    if (drag === null) return;
    const { pointer, moved } = drag;
    drag = null;
    setDragging(false);
    document.body.classList.remove("pane-resizer-sizing");
    release(pointer);
    // A click without a move leaves no remembered width behind. A right pane
    // dragged past its dismiss edge closes only when the pointer is released.
    if (commit && moved) {
      if (props.edge === "end" && props.willClose?.()) {
        props.onPreview(null);
        props.onClose?.();
      } else {
        props.onCommit(width());
      }
    } else {
      props.onPreview(null);
    }
  }

  function onPointerDown(event: PointerEvent): void {
    tip.onPointerDown();
    if (drag !== null || event.button !== 0 || !event.isPrimary) return;
    drag = {
      pointer: event.pointerId,
      x: event.clientX,
      start: width(),
      moved: false,
      max: limit(),
    };
    setDragging(true);
    document.body.classList.add("pane-resizer-sizing");
    handle()?.focus({ preventScroll: true });
    capture(event.pointerId);
  }

  function onPointerMove(event: PointerEvent): void {
    if (drag === null || event.pointerId !== drag.pointer) return;
    if (!drag.moved && Math.abs(event.clientX - drag.x) < 2) return;
    drag.moved = true;
    const direction = props.edge === "start" ? 1 : -1;
    const requested = drag.start + (event.clientX - drag.x) * direction;
    if (props.onDragMove) {
      const current = drag;
      props.onDragMove(requested, {
        get max() {
          return current.max;
        },
        setMax(next: number) {
          current.max = next;
        },
      });
    } else {
      props.onPreview(props.edge === "start" ? Math.min(requested, drag.max) : requested);
    }
  }

  function onKeyDown(event: KeyboardEvent): void {
    if (event.isComposing || drag !== null) return;
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "Enter") {
      event.preventDefault();
      props.onReset();
      return;
    }
    if (props.onKeyAction?.(event)) return;
    if (props.edge === "end" && props.onClose && event.key === "ArrowRight" && width() <= min()) {
      event.preventDefault();
      props.onPreview(null);
      props.onClose();
      return;
    }
    const direction = props.edge === "start" ? 1 : -1;
    const step = (event.shiftKey ? LARGE_STEP : STEP) * direction;
    const target =
      event.key === "Home"
        ? min()
        : event.key === "End"
          ? limit()
          : event.key === "ArrowLeft"
            ? width() - step
            : event.key === "ArrowRight"
              ? width() + step
              : null;
    if (target === null) return;
    event.preventDefault();
    props.onCommit(target);
  }

  onSettled(() => {
    const onEscape = (event: KeyboardEvent) => {
      if (drag !== null && event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        stop(false);
      }
    };
    const onBlur = () => stop(false);
    document.addEventListener("keydown", onEscape, true);
    window.addEventListener("blur", onBlur);
    return () => {
      document.removeEventListener("keydown", onEscape, true);
      window.removeEventListener("blur", onBlur);
      stop(false);
    };
  });

  const classes = () =>
    ["split-resizer", props.class ?? "", dragging() ? "is-dragging" : ""].filter(Boolean).join(" ");

  const separator = (
    <>
      {/* biome-ignore lint/a11y/useSemanticElements: a resizable separator takes focus and values; <hr> cannot. */}
      <div
        ref={setHandle}
        class={classes()}
        role="separator"
        aria-orientation="vertical"
        aria-label={props.label}
        aria-controls={props.controls}
        aria-valuemin={valueMin()}
        aria-valuemax={limit()}
        aria-valuenow={width()}
        aria-valuetext={props.valueText?.(width())}
        tabindex={0}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={(event) => {
          if (drag?.pointer === event.pointerId) stop(true);
        }}
        onPointerCancel={(event) => {
          if (drag?.pointer === event.pointerId) stop(false);
        }}
        onLostPointerCapture={(event) => {
          if (drag?.pointer === event.pointerId) stop(false);
        }}
        onKeyDown={onKeyDown}
        onDblClick={() => props.onReset()}
      />
      <TooltipPopover
        anchor={handle()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.hint}
        onClose={tip.hide}
      />
    </>
  );

  return props.mode === "seam" ? <div class="split-resizer-seam">{separator}</div> : separator;
}
