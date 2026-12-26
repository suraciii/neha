// Shell adapter around SplitResizer for the Roster and Bot/Group overview
// columns. Delegates pointer drag, keyboard navigation, reset, and ARIA
// separator semantics to SplitResizer while owning Roster fold transitions.
import SplitResizer from "@/shared/ui/SplitResizer";
import {
  PANEL_PANE,
  type PaneSide,
  type PaneWidths,
  ROSTER_FOLDED_WIDTH,
  ROSTER_PANE,
} from "./paneWidths";
import "./PaneResizer.css";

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
  const size = () => (props.side === "roster" ? ROSTER_PANE : PANEL_PANE);
  const width = () => Math.round(props.layout.width(props.side));
  const limit = () => Math.round(props.layout.limit(props.side));
  const valueMin = () =>
    props.side === "roster" && props.layout.layout().rosterCollapsed
      ? ROSTER_FOLDED_WIDTH
      : size().min;

  let foldedDuringDrag: boolean | null = null;

  function closePanel(): void {
    props.layout.preview("panel", null);
    if (props.onClose) props.onClose();
    else props.layout.setPanelVisible(false);
  }

  function handleRosterDragMove(
    requested: number,
    state: { max: number; setMax: (next: number) => void },
  ): void {
    if (foldedDuringDrag === null) {
      foldedDuringDrag = props.layout.layout().rosterCollapsed;
    }
    const clamped = Math.min(requested, state.max);
    props.layout.preview("roster", clamped);
    const folded = props.layout.layout().rosterCollapsed;
    if (folded !== foldedDuringDrag) {
      foldedDuringDrag = folded;
      const nextMax = limit();
      state.setMax(nextMax);
      if (!folded) props.layout.preview("roster", Math.min(requested, nextMax));
    }
  }

  function handleRosterKey(event: KeyboardEvent): boolean {
    if (event.key === "Home" || (event.key === "ArrowLeft" && width() <= size().min)) {
      event.preventDefault();
      props.layout.setRosterCollapsed(true);
      return true;
    }
    if (event.key === "ArrowRight" && props.layout.layout().rosterCollapsed) {
      event.preventDefault();
      props.layout.setRosterCollapsed(false, ROSTER_PANE.min);
      return true;
    }
    if (event.key === "End" && props.layout.layout().rosterCollapsed) {
      event.preventDefault();
      props.layout.setRosterCollapsed(false, ROSTER_PANE.min);
      props.layout.commit("roster", limit());
      return true;
    }
    return false;
  }

  return (
    <SplitResizer
      edge={props.side === "roster" ? "start" : "end"}
      mode="overlay"
      class={`pane-resizer pane-resizer--${props.side}`}
      label={props.label}
      hint={props.hint}
      controls={props.controls}
      width={width}
      min={() => size().min}
      max={limit}
      valueMin={valueMin}
      valueText={
        props.valueText
          ? (w) => props.valueText?.(w, props.layout.layout().rosterCollapsed) ?? ""
          : undefined
      }
      onPreview={(raw) => {
        if (raw === null) foldedDuringDrag = null;
        props.layout.preview(props.side, raw);
      }}
      onCommit={(next) => {
        foldedDuringDrag = null;
        props.layout.commit(props.side, next);
      }}
      onReset={() => {
        foldedDuringDrag = null;
        props.layout.reset(props.side);
      }}
      willClose={props.side === "panel" ? () => props.layout.willClose("panel") : undefined}
      onClose={props.side === "panel" ? closePanel : undefined}
      onDragMove={props.side === "roster" ? handleRosterDragMove : undefined}
      onKeyAction={props.side === "roster" ? handleRosterKey : undefined}
    />
  );
}
