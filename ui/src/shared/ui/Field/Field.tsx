import type { JSX } from "@solidjs/web";
import {
  createContext,
  createEffect,
  createSignal,
  createUniqueId,
  Show,
  useContext,
} from "solid-js";
import "./Field.css";

// The form family: one field wraps a label, an optional hint, and its control.
// A field is a form-height (`--h-ctl-md`) control, and a compact (`--h-ctl-sm`)
// control in a filter bar; a textarea always grows from 88px instead of
// inheriting the input height, and a native select inherits the interface font.
export type FieldSize = "sm" | "md";

// The field lends its control id and message ids to the Input, Textarea, or
// Select inside it, so a caller can omit `id`/`forId`/`aria-describedby` and
// still get one associated label and hints in reading order.
interface FieldContextValue {
  controlId: () => string;
  describedBy: () => string | undefined;
  invalid: () => boolean;
  /** A control announces itself (and optional explicit id) to the owning Field. */
  registerControl: (owner: symbol, id: string | undefined) => () => void;
}

const FieldContext = createContext<FieldContextValue | null>(null);

function inputClass(size: FieldSize | undefined, extra: string | undefined): string {
  return ["input", size === "sm" ? "input--sm" : "", extra ?? ""].filter(Boolean).join(" ");
}

function joinIds(...groups: (string | undefined)[]): string | undefined {
  const ids = groups.flatMap((group) => (group ?? "").split(/\s+/)).filter((id) => id.length > 0);
  const unique = [...new Set(ids)];
  return unique.length > 0 ? unique.join(" ") : undefined;
}

// The control's id is the caller's explicit one, else the field's shared id
// (forId, a sibling control's registered id, or the generated one). An explicit
// id is registered with the owning field in an effect, so the label follows it
// and a cleared or unmounted control leaves no stale registration behind.
function useControlId(
  field: FieldContextValue | null,
  explicitId: () => string | undefined,
  generated: string,
): () => string {
  // One stable owner per control instance: every Input/Textarea/Select inside
  // a Field announces its presence (and optional explicit id) so Field renders
  // a `<label for>` only when a real labelable control is mounted inside it.
  const owner = Symbol("field control");
  createEffect(
    () => explicitId(),
    (id) => field?.registerControl(owner, id),
  );
  return () => explicitId() ?? field?.controlId() ?? generated;
}

function ownId(id: string | undefined): string | undefined {
  return id !== undefined && id !== "" ? id : undefined;
}

export interface InputProps {
  size?: FieldSize;
  class?: string;
  type?: "text" | "search" | "password" | "email" | "url" | "number" | "tel" | "date" | "time";
  id?: string;
  name?: string;
  list?: string;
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
  onPaste?: JSX.EventHandlerUnion<HTMLInputElement, ClipboardEvent>;
  onFocus?: JSX.EventHandlerUnion<HTMLInputElement, FocusEvent>;
  onBlur?: JSX.EventHandlerUnion<HTMLInputElement, FocusEvent>;
  onCompositionStart?: JSX.EventHandlerUnion<HTMLInputElement, CompositionEvent>;
  onCompositionEnd?: JSX.EventHandlerUnion<HTMLInputElement, CompositionEvent>;
  ref?: (element: HTMLInputElement) => void;
}

export function Input(props: InputProps) {
  const generated = createUniqueId();
  const field = useContext(FieldContext);
  const id = useControlId(field, () => ownId(props.id), generated);
  const invalid = () => Boolean(props.ariaInvalid || field?.invalid());

  return (
    <input
      ref={props.ref}
      class={inputClass(props.size, props.class)}
      type={props.type ?? "text"}
      id={id()}
      name={props.name}
      list={props.list}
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
      aria-required={props.required || props.ariaRequired ? "true" : undefined}
      aria-invalid={invalid() ? "true" : undefined}
      aria-describedby={joinIds(field?.describedBy(), props.ariaDescribedBy)}
      onInput={props.onInput}
      onChange={props.onChange}
      onKeyDown={props.onKeyDown}
      onPaste={props.onPaste}
      onFocus={props.onFocus}
      onBlur={props.onBlur}
      onCompositionStart={props.onCompositionStart}
      onCompositionEnd={props.onCompositionEnd}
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
  onPaste?: JSX.EventHandlerUnion<HTMLTextAreaElement, ClipboardEvent>;
  onFocus?: JSX.EventHandlerUnion<HTMLTextAreaElement, FocusEvent>;
  onBlur?: JSX.EventHandlerUnion<HTMLTextAreaElement, FocusEvent>;
  ref?: (element: HTMLTextAreaElement) => void;
}

export function Textarea(props: TextareaProps) {
  const generated = createUniqueId();
  const field = useContext(FieldContext);
  const id = useControlId(field, () => ownId(props.id), generated);
  const invalid = () => Boolean(props.ariaInvalid || field?.invalid());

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
      id={id()}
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
      aria-required={props.required || props.ariaRequired ? "true" : undefined}
      aria-invalid={invalid() ? "true" : undefined}
      aria-describedby={joinIds(field?.describedBy(), props.ariaDescribedBy)}
      value={props.value ?? ""}
      onInput={props.onInput}
      onKeyDown={props.onKeyDown}
      onPaste={props.onPaste}
      onFocus={props.onFocus}
      onBlur={props.onBlur}
    />
  );
}

export interface SelectProps {
  size?: FieldSize;
  inline?: boolean;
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
  const generated = createUniqueId();
  const field = useContext(FieldContext);
  const id = useControlId(field, () => ownId(props.id), generated);
  const invalid = () => Boolean(props.ariaInvalid || field?.invalid());

  return (
    <select
      ref={props.ref}
      class={[
        "input",
        "select",
        props.size === "sm" ? "input--sm" : "",
        props.inline ? "select--inline" : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
      id={id()}
      name={props.name}
      value={props.value}
      disabled={props.disabled}
      required={props.required}
      aria-label={props.ariaLabel}
      aria-required={props.required || props.ariaRequired ? "true" : undefined}
      aria-invalid={invalid() ? "true" : undefined}
      aria-describedby={joinIds(field?.describedBy(), props.ariaDescribedBy)}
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
  /** Renders the hint in the warning tone for a missing required value. */
  hintWarn?: boolean;
  hintId?: string;
  error?: string;
  errorId?: string;
  class?: string;
  children?: JSX.Element;
}) {
  const generatedId = createUniqueId();
  const [registered, setRegistered] = createSignal<{ owner: symbol; id: string } | null>(null);
  const [controlCount, setControlCount] = createSignal(0);
  const controlId = () => props.forId ?? registered()?.id ?? generatedId;
  const hasControlTarget = () => Boolean(props.forId || controlCount() > 0);
  const hintId = () => props.hintId ?? `${generatedId}-hint`;
  const errorId = () => props.errorId ?? `${generatedId}-error`;
  // Hints read before errors, matching the order they render below the control.
  const describedBy = () => {
    const ids = [props.hint ? hintId() : undefined, props.error ? errorId() : undefined].filter(
      (id): id is string => id !== undefined,
    );
    return ids.length > 0 ? ids.join(" ") : undefined;
  };
  const invalid = () => Boolean(props.error);
  const registerControl = (owner: symbol, id: string | undefined): (() => void) => {
    setControlCount((count) => count + 1);
    if (id !== undefined) {
      setRegistered((current) =>
        current?.owner === owner && current.id === id ? current : { owner, id },
      );
    }
    return () => {
      setControlCount((count) => Math.max(0, count - 1));
      if (id !== undefined) {
        setRegistered((current) => (current?.owner === owner ? null : current));
      }
    };
  };
  const context: FieldContextValue = {
    controlId,
    describedBy,
    invalid,
    registerControl,
  };

  return (
    <FieldContext value={context}>
      <div class={["field", props.class ?? ""].filter(Boolean).join(" ")}>
        <Show when={props.label}>
          {(label) => (
            <Show when={hasControlTarget()} fallback={<span class="field__label">{label()}</span>}>
              <label class="field__label" for={controlId()}>
                {label()}
              </label>
            </Show>
          )}
        </Show>
        {props.children}
        <Show when={props.hint}>
          {(hint) => (
            <span
              class={["field__hint", props.hintWarn ? "field__hint--warn" : ""]
                .filter(Boolean)
                .join(" ")}
              id={hintId()}
            >
              {hint()}
            </span>
          )}
        </Show>
        <Show when={props.error}>
          {(error) => (
            <p class="field__error" id={errorId()} role="alert">
              {error()}
            </p>
          )}
        </Show>
      </div>
    </FieldContext>
  );
}
