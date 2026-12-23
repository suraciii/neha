import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, onSettled } from "solid-js";

import { Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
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
  const [toggleEl, setToggleEl] = createSignal<HTMLButtonElement>();
  const toggleLabel = () => (visible() ? props.hideLabel : props.showLabel);
  const tip = useTooltip({
    content: toggleLabel,
    anchor: toggleEl,
    disabled: () => Boolean(props.disabled),
    describe: () => false,
    keyboardFocusOnly: true,
  });
  // The toggle names the input's real id. A Field around this control owns
  // that id (its `forId`, a registered id, or its generated one), so reading
  // the mounted input keeps the label, input, and toggle on the same id.
  const [controlId, setControlId] = createSignal<string | undefined>();
  const toggleControls = () => props.id ?? controlId();
  let inputEl: HTMLInputElement | undefined;
  const syncControlId = () => {
    setControlId(inputEl?.id || undefined);
  };
  onSettled(() => {
    syncControlId();
  });
  createEffect(
    () => props.id,
    () => {
      syncControlId();
    },
  );

  return (
    <div class={["password-input", props.class ?? ""].filter(Boolean).join(" ")}>
      <Input
        ref={(element) => {
          inputEl = element;
          props.ref?.(element);
        }}
        size={props.size}
        class="password-input__field"
        type={visible() ? "text" : "password"}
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
        ref={setToggleEl}
        type="button"
        class="password-input__toggle"
        aria-label={toggleLabel()}
        aria-controls={toggleControls()}
        disabled={props.disabled}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={() => setVisible((shown) => !shown)}
      >
        <Icon name={visible() ? "eye-off" : "eye"} size="sm" />
      </button>
      <TooltipPopover
        anchor={toggleEl()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={toggleLabel()}
        onClose={tip.hide}
      />
    </div>
  );
}
