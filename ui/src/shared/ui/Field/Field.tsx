import type { JSX } from "@solidjs/web";

// The form family: one field wraps a label, an optional hint, and its control.
// A field is a 40px control on a form, and a 32px inline control in a filter
// bar; a textarea always grows from 88px instead of inheriting the input
// height, and a native select inherits the interface font.
export type FieldSize = "sm" | "md";

function inputClass(size: FieldSize | undefined, extra: string | undefined): string {
  return ["input", size === "sm" ? "input--sm" : "", extra ?? ""].filter(Boolean).join(" ");
}

export interface InputProps {
  size?: FieldSize;
  class?: string;
  type?: "text" | "search" | "password" | "email" | "url" | "number" | "tel" | "date" | "time";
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

export function Input(props: InputProps) {
  return (
    <input
      ref={props.ref}
      class={inputClass(props.size, props.class)}
      type={props.type ?? "text"}
      id={props.id}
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
      spellcheck={props.spellcheck === undefined ? undefined : props.spellcheck ? "true" : "false"}
      autofocus={props.autofocus}
      inputmode={props.inputmode}
      disabled={props.disabled}
      required={props.required}
      readonly={props.readonly}
      aria-label={props.ariaLabel}
      aria-required={props.ariaRequired ? "true" : undefined}
      aria-invalid={props.ariaInvalid ? "true" : undefined}
      aria-describedby={props.ariaDescribedBy}
      onInput={props.onInput}
      onChange={props.onChange}
      onKeyDown={props.onKeyDown}
      onFocus={props.onFocus}
      onBlur={props.onBlur}
    />
  );
}

export interface TextareaProps {
  size?: FieldSize;
  class?: string;
  id?: string;
  name?: string;
  value?: string;
  placeholder?: string;
  rows?: number;
  autocomplete?: string;
  spellcheck?: boolean;
  disabled?: boolean;
  required?: boolean;
  readonly?: boolean;
  ariaLabel?: string;
  ariaRequired?: boolean;
  ariaInvalid?: boolean;
  ariaDescribedBy?: string;
  onInput?: JSX.EventHandlerUnion<HTMLTextAreaElement, InputEvent>;
  onKeyDown?: JSX.EventHandlerUnion<HTMLTextAreaElement, KeyboardEvent>;
  ref?: (element: HTMLTextAreaElement) => void;
}

export function Textarea(props: TextareaProps) {
  return (
    <textarea
      ref={props.ref}
      class={[
        "input",
        "input--multiline",
        props.size === "sm" ? "input--sm" : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
      id={props.id}
      name={props.name}
      rows={props.rows}
      placeholder={props.placeholder}
      autocomplete={props.autocomplete}
      // The attribute is enumerated rather than boolean, so the DOM keeps the
      // word: a JS boolean would leave the textarea unmarked.
      spellcheck={props.spellcheck === undefined ? undefined : props.spellcheck ? "true" : "false"}
      disabled={props.disabled}
      required={props.required}
      readonly={props.readonly}
      aria-label={props.ariaLabel}
      aria-required={props.ariaRequired ? "true" : undefined}
      aria-invalid={props.ariaInvalid ? "true" : undefined}
      aria-describedby={props.ariaDescribedBy}
      value={props.value ?? ""}
      onInput={props.onInput}
      onKeyDown={props.onKeyDown}
    />
  );
}

export interface SelectProps {
  size?: FieldSize;
  class?: string;
  id?: string;
  name?: string;
  value?: string;
  disabled?: boolean;
  required?: boolean;
  ariaLabel?: string;
  ariaRequired?: boolean;
  ariaInvalid?: boolean;
  ariaDescribedBy?: string;
  onChange?: JSX.EventHandlerUnion<HTMLSelectElement, Event>;
  ref?: (element: HTMLSelectElement) => void;
  children?: JSX.Element;
}

export function Select(props: SelectProps) {
  return (
    <select
      ref={props.ref}
      class={["input", "select", props.size === "sm" ? "input--sm" : "", props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
      id={props.id}
      name={props.name}
      value={props.value}
      disabled={props.disabled}
      required={props.required}
      aria-label={props.ariaLabel}
      aria-required={props.ariaRequired ? "true" : undefined}
      aria-invalid={props.ariaInvalid ? "true" : undefined}
      aria-describedby={props.ariaDescribedBy}
      onChange={props.onChange}
    >
      {props.children}
    </select>
  );
}

export function Field(props: {
  label?: string;
  forId?: string;
  hint?: string;
  hintId?: string;
  error?: string;
  errorId?: string;
  class?: string;
  children?: JSX.Element;
}) {
  return (
    <div class={["field", props.class ?? ""].filter(Boolean).join(" ")}>
      {props.label ? (
        props.forId ? (
          <label class="field__label" for={props.forId}>
            {props.label}
          </label>
        ) : (
          <span class="field__label">{props.label}</span>
        )
      ) : null}
      {props.children}
      {props.error ? (
        <p class="field__error" id={props.errorId} role="alert">
          {props.error}
        </p>
      ) : null}
      {props.hint ? (
        <span class="field__hint" id={props.hintId}>
          {props.hint}
        </span>
      ) : null}
    </div>
  );
}
