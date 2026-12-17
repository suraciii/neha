import type { JSX } from "@solidjs/web";
import "./Checkbox.css";

export interface CheckboxProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  id?: string;
  name?: string;
  disabled?: boolean;
  class?: string;
  ariaLabel?: string;
  ariaRequired?: boolean;
  ariaInvalid?: boolean;
  ariaDescribedBy?: string;
  children?: JSX.Element;
}

export default function Checkbox(props: CheckboxProps) {
  return (
    <label class={["check", props.class ?? ""].filter(Boolean).join(" ")}>
      <input
        type="checkbox"
        id={props.id}
        name={props.name}
        checked={props.checked}
        disabled={props.disabled}
        aria-label={props.ariaLabel}
        aria-required={props.ariaRequired ? "true" : undefined}
        aria-invalid={props.ariaInvalid ? "true" : undefined}
        aria-describedby={props.ariaDescribedBy}
        onChange={(event) => props.onChange(event.currentTarget.checked)}
      />
      {props.children}
    </label>
  );
}
