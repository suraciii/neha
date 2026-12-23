// A draggable divider between a fixed shell column and the conversation. It is
// a full-height separator, not a grab bar: the pane border is the resting mark
// and a hairline appears on hover, focus, and drag. Pointer events cover mouse,
// touch, and pen; the keyboard moves and resets it.
import { createSignal, onSettled } from "solid-js";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  PANEL_PANE,
  type PaneSide,
  type PaneWidths,
  ROSTER_FOLDED_WIDTH,
  ROSTER_PANE,
} from "./paneWidths";
import "./PaneResizer.css";

const STEP = 8;
const LARGE_STEP = 32;

export interface PaneResizerProps {
  side: PaneSide;
  layout: PaneWidths;
  /** The separator's accessible name, e.g. "Bot list width". */
  label: string;
  /** What dragging and double-clicking do; shown as the tooltip. */
  hint?: string;
  /** The id of the column this separator sizes. */
  controls?: string;
  /** How assistive technology reads the current value. */
  valueText?: (width: number, collapsed: boolean) => string;
  /** The page's own close command for a panel dragged past its dismiss edge. */
  onClose?: () => void;
}

export default function PaneResizer(props: PaneResizerProps) {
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
    folded: boolean;
  } | null = null;

  const size = () => (props.side === "roster" ? ROSTER_PANE : PANEL_PANE);
  const width = () => Math.round(props.layout.width(props.side));
  const limit = () => Math.round(props.layout.limit(props.side));
  const valueMin = () =>
    props.side === "roster" && props.layout.layout().rosterCollapsed
      ? ROSTER_FOLDED_WIDTH
      : size().min;

  function capture(pointer: number): void {
    try {
      handle()?.setPointerCapture(pointer);
    } catch {
      // A browser without pointer capture still receives the moves it targets.
    }
  }

  function release(pointer: number): void {
    try {
      const element = handle();
      if (element?.hasPointerCapture?.(pointer)) element.releasePointerCapture(pointer);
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
    // A click without a move leaves no remembered width behind. A panel that
    // crossed its dismiss edge closes only now, when the pointer is released.
    if (commit && moved) {
      if (props.side === "panel" && props.layout.willClose("panel")) {
        props.layout.preview("panel", null);
        if (props.onClose) props.onClose();
        else props.layout.setPanelVisible(false);
      } else {
        props.layout.commit(props.side, width());
      }
    } else props.layout.preview(props.side, null);
  }

  function setWidth(next: number): void {
    props.layout.commit(props.side, next);
  }

  function closePanel(): void {
    props.layout.preview("panel", null);
    if (props.onClose) props.onClose();
    else props.layout.setPanelVisible(false);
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
      folded: props.layout.layout().rosterCollapsed,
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
    const direction = props.side === "roster" ? 1 : -1;
    let requested = drag.start + (event.clientX - drag.x) * direction;
    if (props.side === "roster") requested = Math.min(requested, drag.max);
    props.layout.preview(props.side, requested);
    if (props.side === "roster") {
      const folded = props.layout.layout().rosterCollapsed;
      if (folded !== drag.folded) {
        drag.folded = folded;
        drag.max = limit();
        if (!folded) props.layout.preview("roster", Math.min(requested, drag.max));
      }
    }
  }

  function onKeyDown(event: KeyboardEvent): void {
    if (event.isComposing || drag !== null) return;
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "Enter") {
      event.preventDefault();
      props.layout.reset(props.side);
      return;
    }
    if (props.side === "roster") {
      if (event.key === "Home" || (event.key === "ArrowLeft" && width() <= size().min)) {
        event.preventDefault();
        props.layout.setRosterCollapsed(true);
        return;
      }
      if (event.key === "ArrowRight" && props.layout.layout().rosterCollapsed) {
        event.preventDefault();
        props.layout.setRosterCollapsed(false, ROSTER_PANE.min);
        return;
      }
      if (event.key === "End" && props.layout.layout().rosterCollapsed) {
        event.preventDefault();
        props.layout.setRosterCollapsed(false, ROSTER_PANE.min);
        setWidth(limit());
        return;
      }
    } else if (event.key === "ArrowRight" && width() <= size().min) {
      event.preventDefault();
      closePanel();
      return;
    }
    // Arrow keys move the divider the way they point; Shift takes a larger step.
    const direction = props.side === "roster" ? 1 : -1;
    const step = (event.shiftKey ? LARGE_STEP : STEP) * direction;
    const target =
      event.key === "Home"
        ? size().min
        : event.key === "End"
          ? limit()
          : event.key === "ArrowLeft"
            ? width() - step
            : event.key === "ArrowRight"
              ? width() + step
              : null;
    if (target === null) return;
    event.preventDefault();
    setWidth(target);
  }

  onSettled(() => {
    if (props.side === "panel") props.layout.setPanelVisible(true);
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
      if (props.side === "panel") props.layout.setPanelVisible(false);
    };
  });

  return (
    <>
      {/* biome-ignore lint/a11y/useSemanticElements: a resizable separator takes focus and values; <hr> cannot. */}
      <div
        ref={setHandle}
        class={`pane-resizer pane-resizer--${props.side}${dragging() ? " is-dragging" : ""}`}
        role="separator"
        aria-orientation="vertical"
        aria-label={props.label}
        aria-controls={props.controls}
        aria-valuemin={valueMin()}
        aria-valuemax={limit()}
        aria-valuenow={width()}
        aria-valuetext={props.valueText?.(width(), props.layout.layout().rosterCollapsed)}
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
        onDblClick={() => props.layout.reset(props.side)}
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
}
