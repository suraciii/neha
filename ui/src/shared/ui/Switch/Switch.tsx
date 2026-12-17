import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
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
  const classes = () => ["switch", props.class ?? ""].filter(Boolean).join(" ");
  return (
    <Show
      when={props.embedded}
      fallback={
        <label class={classes()}>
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
            title={props.title}
            onChange={(event) => props.onChange(event.currentTarget.checked)}
          />
          <span class="switch__track" aria-hidden="true">
            <span class="switch__thumb" />
          </span>
          {props.children}
        </label>
      }
    >
      <span class={classes()}>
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
          title={props.title}
          onChange={(event) => props.onChange(event.currentTarget.checked)}
        />
        <span class="switch__track" aria-hidden="true">
          <span class="switch__thumb" />
        </span>
        {props.children}
      </span>
    </Show>
  );
}
