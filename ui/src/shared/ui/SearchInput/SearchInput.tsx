import type { JSX } from "@solidjs/web";
import { createSignal, onCleanup, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import Kbd from "@/shared/ui/Kbd";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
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

function SearchClearButton(props: { label: string; onClear: () => void }) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.label,
    anchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        type="button"
        class="search-input__clear"
        aria-label={props.label}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClear}
      >
        <Icon name="x" size="sm" />
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        onClose={tip.hide}
      />
    </>
  );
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
        <SearchClearButton label={clearLabel()} onClear={clear} />
      </Show>
      <Show when={props.shortcut && props.value.length === 0 && !props.disabled}>
        <Kbd size="sm" class="search-input__shortcut" ariaHidden>
          {props.shortcut}
        </Kbd>
      </Show>
    </div>
  );
}
