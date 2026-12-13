// A draggable divider between a fixed shell column and the conversation. It is
// a full-height separator, not a grab bar: the pane border is the resting mark
// and a hairline appears on hover, focus, and drag. Pointer events cover mouse,
// touch, and pen; the keyboard moves and resets it.
import { createSignal, onSettled } from "solid-js";
import { PANEL_PANE, type PaneSide, type PaneWidths, ROSTER_PANE } from "./paneWidths";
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
  valueText?: (width: number) => string;
}

export default function PaneResizer(props: PaneResizerProps) {
  let handle: HTMLDivElement | undefined;
  const [dragging, setDragging] = createSignal(false);
  let drag: { pointer: number; x: number; start: number; moved: boolean } | null = null;

  const size = () => (props.side === "roster" ? ROSTER_PANE : PANEL_PANE);
  const width = () => Math.round(props.layout.width(props.side));
  const limit = () => Math.round(props.layout.limit(props.side));

  function capture(pointer: number): void {
    try {
      handle?.setPointerCapture(pointer);
    } catch {
      // A browser without pointer capture still receives the moves it targets.
    }
  }

  function release(pointer: number): void {
    try {
      if (handle?.hasPointerCapture?.(pointer)) handle.releasePointerCapture(pointer);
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
    // A click without a move leaves no remembered width behind.
    if (commit && moved) props.layout.commit(props.side, width());
    else props.layout.preview(props.side, null);
  }

  function setWidth(next: number): void {
    props.layout.commit(props.side, next);
  }

  function onPointerDown(event: PointerEvent): void {
    if (drag !== null || event.button !== 0 || !event.isPrimary) return;
    drag = { pointer: event.pointerId, x: event.clientX, start: width(), moved: false };
    setDragging(true);
    document.body.classList.add("pane-resizer-sizing");
    handle?.focus({ preventScroll: true });
    capture(event.pointerId);
  }

  function onPointerMove(event: PointerEvent): void {
    if (drag === null || event.pointerId !== drag.pointer) return;
    drag.moved = true;
    const direction = props.side === "roster" ? 1 : -1;
    props.layout.preview(props.side, drag.start + (event.clientX - drag.x) * direction);
  }

  function onKeyDown(event: KeyboardEvent): void {
    if (event.isComposing || drag !== null) return;
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "Enter") {
      event.preventDefault();
      props.layout.reset(props.side);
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
    // biome-ignore lint/a11y/useSemanticElements: a resizable separator takes focus and values; <hr> cannot.
    <div
      ref={handle}
      class={`pane-resizer pane-resizer--${props.side}${dragging() ? " is-dragging" : ""}`}
      role="separator"
      aria-orientation="vertical"
      aria-label={props.label}
      aria-controls={props.controls}
      aria-valuemin={size().min}
      aria-valuemax={limit()}
      aria-valuenow={width()}
      aria-valuetext={props.valueText?.(width())}
      title={props.hint}
      tabindex={0}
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
  );
}
