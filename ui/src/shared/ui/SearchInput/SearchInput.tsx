import type { JSX } from "@solidjs/web";
import { onCleanup, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import Kbd from "@/shared/ui/Kbd";
import "./SearchInput.css";

export interface SearchInputProps {
  value: string;
  onInput: (value: string) => void;
  placeholder?: string;
  ariaLabel?: string;
  clearLabel?: string;
  shortcut?: string;
  size?: "sm" | "md";
  id?: string;
  name?: string;
  spellcheck?: boolean;
  disabled?: boolean;
  class?: string;
  role?: JSX.HTMLAttributes<HTMLInputElement>["role"];
  ariaExpanded?: boolean;
  ariaControls?: string;
  ariaActiveDescendant?: string;
  ariaAutocomplete?: JSX.AriaAttributes["aria-autocomplete"];
  ariaHasPopup?: JSX.AriaAttributes["aria-haspopup"];
  ariaDescribedBy?: string;
  ref?: (element: HTMLInputElement) => void;
  onKeyDown?: JSX.EventHandlerUnion<HTMLInputElement, KeyboardEvent>;
  onFocus?: JSX.EventHandlerUnion<HTMLInputElement, FocusEvent>;
  onBlur?: JSX.EventHandlerUnion<HTMLInputElement, FocusEvent>;
}

export default function SearchInput(props: SearchInputProps) {
  let inputRef: HTMLInputElement | undefined;

  onCleanup(() => {
    inputRef?.removeEventListener("keydown", handleKeyDown);
  });

  const clearLabel = () => props.clearLabel ?? t("common.clearSearch");

  function clear() {
    props.onInput("");
    inputRef?.focus();
  }

  // Solid accepts a plain handler or a bound `[handler, data]` pair; the owner
  // runs first so a Combobox can claim Escape before the field clears itself.
  function callOwner(event: KeyboardEvent & { currentTarget: HTMLInputElement; target: Element }) {
    const handler = props.onKeyDown;
    if (handler === undefined) return;
    if (Array.isArray(handler)) {
      const bound = handler as unknown as [(data: unknown, event: KeyboardEvent) => void, unknown];
      bound[0].call(event.currentTarget, bound[1], event);
    } else {
      const plain = handler as unknown as (event: KeyboardEvent) => void;
      plain.call(event.currentTarget, event);
    }
  }

  function handleKeyDown(event: KeyboardEvent) {
    callOwner(event as KeyboardEvent & { currentTarget: HTMLInputElement; target: Element });
    if (
      event.defaultPrevented ||
      props.disabled ||
      event.isComposing ||
      event.keyCode === 229 ||
      event.key !== "Escape" ||
      props.value.length === 0
    ) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    clear();
  }

  return (
    <div
      class={[
        "search-input",
        props.size === "sm" ? "search-input--sm" : "",
        props.value.length > 0 ? "search-input--has-value" : "",
        props.shortcut && props.value.length === 0 ? "search-input--has-shortcut" : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <span class="search-input__icon" aria-hidden="true">
        <Icon name="search" size="sm" />
      </span>
      {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: combobox ARIA needs a role */}
      <input
        ref={(element) => {
          inputRef?.removeEventListener("keydown", handleKeyDown);
          inputRef = element;
          element.addEventListener("keydown", handleKeyDown);
          props.ref?.(element);
        }}
        class="search-input__field"
        type="search"
        id={props.id}
        name={props.name}
        value={props.value}
        placeholder={props.placeholder}
        autocomplete="off"
        spellcheck={
          props.spellcheck === undefined ? undefined : props.spellcheck ? "true" : "false"
        }
        role={props.role}
        aria-label={props.ariaLabel ?? props.placeholder}
        aria-expanded={
          props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false"
        }
        aria-controls={props.ariaControls}
        aria-activedescendant={props.ariaActiveDescendant}
        aria-autocomplete={props.ariaAutocomplete}
        aria-haspopup={props.ariaHasPopup}
        aria-describedby={props.ariaDescribedBy}
        disabled={props.disabled}
        onInput={(event) => props.onInput(event.currentTarget.value)}
        onFocus={props.onFocus}
        onBlur={props.onBlur}
      />
      <Show when={props.value.length > 0 && !props.disabled}>
        <button
          type="button"
          class="search-input__clear"
          aria-label={clearLabel()}
          title={clearLabel()}
          onClick={clear}
        >
          <Icon name="x" size="sm" />
        </button>
      </Show>
      <Show when={props.shortcut && props.value.length === 0 && !props.disabled}>
        <Kbd size="sm" class="search-input__shortcut" ariaHidden>
          {props.shortcut}
        </Kbd>
      </Show>
    </div>
  );
}
