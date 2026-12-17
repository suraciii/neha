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
  ariaLabel?: string;
  children?: JSX.Element;
}

export default function Radio(props: RadioProps) {
  return (
    <label class={["radio", props.class ?? ""].filter(Boolean).join(" ")}>
      <input
        type="radio"
        id={props.id}
        name={props.name}
        value={props.value}
        checked={props.checked}
        disabled={props.disabled}
        aria-label={props.ariaLabel}
        onChange={() => props.onChange(props.value)}
      />
      {props.children}
    </label>
  );
}
