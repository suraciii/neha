import type { JSX } from "@solidjs/web";
import { createSignal } from "solid-js";

import { dataAttrs } from "@/shared/lib/interaction";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";

export interface ShapeOptionButtonProps {
  label: string;
  selected: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: JSX.Element;
  [key: `data-${string}`]: string | boolean | undefined;
}

// One visual avatar option swatch inside `.bpe__shape-grid`: keeps the exact
// button element as the grid item (no extra wrapper DOM) while showing its
// localized name through the shared design-system tooltip on hover and focus.
export default function ShapeOptionButton(props: ShapeOptionButtonProps) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.label,
    anchor,
    disabled: () => Boolean(props.disabled),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        {...dataAttrs(props)}
        ref={setAnchor}
        class={`bpe__shape${props.selected ? " is-selected" : ""}`}
        type="button"
        aria-label={props.label}
        aria-pressed={props.selected ? "true" : "false"}
        disabled={props.disabled}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        {props.children}
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        onClose={tip.hide}
      />
    </>
  );
}
