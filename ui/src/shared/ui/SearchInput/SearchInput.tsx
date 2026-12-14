import type { JSX } from "@solidjs/web";
import { onCleanup, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";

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

  function clear() {
    props.onInput("");
    inputRef?.focus();
  }

  function handleKeyDown(event: KeyboardEvent) {
    if (typeof props.onKeyDown === "function") {
      props.onKeyDown(
        event as KeyboardEvent & { currentTarget: HTMLInputElement; target: Element },
      );
    }
    if (
      !event.defaultPrevented &&
      !event.isComposing &&
      event.keyCode !== 229 &&
      event.key === "Escape" &&
      props.value.length > 0
    ) {
      event.preventDefault();
      event.stopPropagation();
      clear();
    }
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
        aria-label={props.ariaLabel ?? props.placeholder}
        disabled={props.disabled}
        onInput={(event) => props.onInput(event.currentTarget.value)}
        onFocus={props.onFocus}
        onBlur={props.onBlur}
      />
      <Show when={props.value.length > 0 && !props.disabled}>
        <button
          type="button"
          class="search-input__clear"
          aria-label={props.clearLabel ?? t("browse.search.clear")}
          title={props.clearLabel ?? t("browse.search.clear")}
          onClick={clear}
        >
          <Icon name="x" size="sm" />
        </button>
      </Show>
      <Show when={props.shortcut && props.value.length === 0 && !props.disabled}>
        <span class="search-input__shortcut" aria-hidden="true">
          {props.shortcut}
        </span>
      </Show>
    </div>
  );
}
