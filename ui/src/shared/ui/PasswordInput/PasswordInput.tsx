import type { JSX } from "@solidjs/web";
import { createSignal, createUniqueId } from "solid-js";

import { Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import "./PasswordInput.css";

export interface PasswordInputProps {
  /** Accessible label of the toggle while the value is hidden. */
  showLabel: string;
  /** Accessible label of the toggle while the value is visible. */
  hideLabel: string;
  size?: "sm" | "md";
  class?: string;
  id?: string;
  name?: string;
  value?: string | number;
  placeholder?: string;
  min?: string | number;
  max?: string | number;
  minlength?: number;
  maxlength?: number;
  pattern?: string;
  step?: string;
  autocomplete?: string;
  autocapitalize?: "off" | "none" | "on" | "sentences" | "words" | "characters";
  spellcheck?: boolean;
  autofocus?: boolean;
  inputmode?: "text" | "search" | "email" | "url" | "numeric" | "decimal" | "tel";
  disabled?: boolean;
  required?: boolean;
  readonly?: boolean;
  ariaLabel?: string;
  ariaRequired?: boolean;
  ariaInvalid?: boolean;
  ariaDescribedBy?: string;
  onInput?: JSX.EventHandlerUnion<HTMLInputElement, InputEvent>;
  onChange?: JSX.EventHandlerUnion<HTMLInputElement, Event>;
  onKeyDown?: JSX.EventHandlerUnion<HTMLInputElement, KeyboardEvent>;
  onFocus?: JSX.EventHandlerUnion<HTMLInputElement, FocusEvent>;
  onBlur?: JSX.EventHandlerUnion<HTMLInputElement, FocusEvent>;
  ref?: (element: HTMLInputElement) => void;
}

// The shared password field: the Input primitive plus one right-aligned eye
// toggle that switches between password and text without losing focus or
// dropping any of the field's ARIA and event props.
export default function PasswordInput(props: PasswordInputProps) {
  const [visible, setVisible] = createSignal(false);
  const toggleLabel = () => (visible() ? props.hideLabel : props.showLabel);
  // One stable id belongs to the field, whether the caller named it or not, so
  // the toggle always names a real control. A Field around it coordinates its
  // label to this id.
  const generatedId = createUniqueId();
  const inputId = () => props.id ?? generatedId;

  return (
    <div class={["password-input", props.class ?? ""].filter(Boolean).join(" ")}>
      <Input
        ref={props.ref}
        size={props.size}
        class="password-input__field"
        type={visible() ? "text" : "password"}
        id={inputId()}
        name={props.name}
        value={props.value}
        placeholder={props.placeholder}
        min={props.min}
        max={props.max}
        minlength={props.minlength}
        maxlength={props.maxlength}
        pattern={props.pattern}
        step={props.step}
        autocomplete={props.autocomplete}
        autocapitalize={props.autocapitalize}
        spellcheck={props.spellcheck}
        autofocus={props.autofocus}
        inputmode={props.inputmode}
        disabled={props.disabled}
        required={props.required}
        readonly={props.readonly}
        ariaLabel={props.ariaLabel}
        ariaRequired={props.ariaRequired}
        ariaInvalid={props.ariaInvalid}
        ariaDescribedBy={props.ariaDescribedBy}
        onInput={props.onInput}
        onChange={props.onChange}
        onKeyDown={props.onKeyDown}
        onFocus={props.onFocus}
        onBlur={props.onBlur}
      />
      <button
        type="button"
        class="password-input__toggle"
        aria-label={toggleLabel()}
        title={toggleLabel()}
        aria-controls={inputId()}
        disabled={props.disabled}
        onClick={() => setVisible((shown) => !shown)}
      >
        <Icon name={visible() ? "eye-off" : "eye"} size="sm" />
      </button>
    </div>
  );
}
