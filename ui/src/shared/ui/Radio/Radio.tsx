import type { JSX } from "@solidjs/web";
import { createSignal } from "solid-js";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./Radio.css";

export interface RadioProps {
  name: string;
  value: string;
  checked: boolean;
  onChange: (value: string) => void;
  id?: string;
  disabled?: boolean;
  class?: string;
  /** Class for the native input when a row hides or styles its radio directly. */
  inputClass?: string;
  /** Tooltip for the label row. */
  title?: string;
  ariaLabel?: string;
  /** Presses on the radio itself, including one on an already-checked radio. */
  onClick?: JSX.EventHandlerUnion<HTMLInputElement, MouseEvent>;
  children?: JSX.Element;
}

export default function Radio(props: RadioProps) {
  const [anchor, setAnchor] = createSignal<HTMLLabelElement>();
  const tip = useTooltip({
    content: () => props.title,
    anchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <label
        ref={setAnchor}
        class={["radio", props.class ?? ""].filter(Boolean).join(" ")}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocusIn={tip.onFocusIn}
        onFocusOut={tip.onFocusOut}
      >
        <input
          class={props.inputClass}
          type="radio"
          id={props.id}
          name={props.name}
          value={props.value}
          checked={props.checked}
          disabled={props.disabled}
          aria-label={props.ariaLabel}
          onClick={props.onClick}
          onChange={() => props.onChange(props.value)}
        />
        {props.children}
      </label>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.title}
        onClose={tip.hide}
      />
    </>
  );
}
