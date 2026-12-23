import type { JSX } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./Switch.css";

export interface SwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  ref?: (element: HTMLInputElement) => void;
  id?: string;
  name?: string;
  disabled?: boolean;
  /** Set when an outer `<label>` already owns the row hit area. */
  embedded?: boolean;
  class?: string;
  ariaLabel?: string;
  ariaDescribedBy?: string;
  title?: string;
  children?: JSX.Element;
}

export default function Switch(props: SwitchProps) {
  const [anchor, setAnchor] = createSignal<HTMLElement>();
  const classes = () => ["switch", props.class ?? ""].filter(Boolean).join(" ");
  const tip = useTooltip({
    content: () => props.title,
    anchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <Show
        when={props.embedded}
        fallback={
          <label
            ref={setAnchor}
            class={classes()}
            onMouseEnter={tip.onMouseEnter}
            onMouseLeave={tip.onMouseLeave}
            onPointerDown={tip.onPointerDown}
            onFocusIn={tip.onFocusIn}
            onFocusOut={tip.onFocusOut}
          >
            <input
              class="switch__input"
              type="checkbox"
              role="switch"
              ref={props.ref}
              aria-checked={props.checked ? "true" : "false"}
              id={props.id}
              name={props.name}
              checked={props.checked}
              disabled={props.disabled}
              aria-label={props.ariaLabel}
              aria-describedby={props.ariaDescribedBy}
              onChange={(event) => props.onChange(event.currentTarget.checked)}
            />
            <span class="switch__track" aria-hidden="true">
              <span class="switch__thumb" />
            </span>
            {props.children}
          </label>
        }
      >
        {/* biome-ignore lint/a11y/noStaticElementInteractions: listens only for hover and bubbling focus from the switch input inside. */}
        <span
          ref={setAnchor}
          class={classes()}
          onMouseEnter={tip.onMouseEnter}
          onMouseLeave={tip.onMouseLeave}
          onPointerDown={tip.onPointerDown}
          onFocusIn={tip.onFocusIn}
          onFocusOut={tip.onFocusOut}
        >
          <input
            class="switch__input"
            type="checkbox"
            role="switch"
            ref={props.ref}
            aria-checked={props.checked ? "true" : "false"}
            id={props.id}
            name={props.name}
            checked={props.checked}
            disabled={props.disabled}
            aria-label={props.ariaLabel}
            aria-describedby={props.ariaDescribedBy}
            onChange={(event) => props.onChange(event.currentTarget.checked)}
          />
          <span class="switch__track" aria-hidden="true">
            <span class="switch__thumb" />
          </span>
          {props.children}
        </span>
      </Show>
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
