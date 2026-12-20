import type { JSX } from "@solidjs/web";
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
  return (
    <label class={["radio", props.class ?? ""].filter(Boolean).join(" ")} title={props.title}>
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
  );
}
