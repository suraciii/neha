import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";

import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import SearchInput from "@/shared/ui/SearchInput";
import "./Combobox.css";

export interface ComboboxOption {
  value: string;
  label: string;
  description?: string;
  /** Extra searchable words that stay out of the visible row, such as aliases. */
  keywords?: string;
  disabled?: boolean;
}

export interface ComboboxGroup {
  label: string;
  options: ComboboxOption[];
}

export interface ComboboxProps {
  /** Names the trigger, the search field, and the list for a reader. */
  label: string;
  value: string;
  onChange: (value: string) => void;
  /** Flat options; ignored when `groups` is supplied. */
  items?: ComboboxOption[];
  groups?: ComboboxGroup[];
  /** Shown on the trigger while no option is chosen. */
  placeholder?: string;
  /** Placeholder for the filter field (defaults to the label). */
  searchPlaceholder?: string;
  /** Empty-state title shown when no option matches the query. */
  emptyLabel: string | ((query: string) => string);
  /** Accessible label of the filter field's Clear control. */
  clearLabel?: string;
  disabled?: boolean;
  /** Called when the picker opens or closes, for callers that load options lazily. */
  onOpenChange?: (open: boolean) => void;
  /** Renders the chosen label as plain text instead of a picker. */
  readonly?: boolean;
  id?: string;
  name?: string;
  describedBy?: string;
  class?: string;
  /** Extra classes for the trigger button, for a caller-owned surface. */
  triggerClass?: string;
  align?: "start" | "end";
  minWidth?: number;
  maxWidth?: number;
}

type FlatOption = {
  option: ComboboxOption;
  groupId?: string;
  id: string;
};

type FilteredGroup = {
  id: string;
  label: string;
  entries: FlatOption[];
};

function matches(option: ComboboxOption, needle: string): boolean {
  return (
    option.label.toLowerCase().includes(needle) ||
    option.value.toLowerCase().includes(needle) ||
    (option.keywords?.toLowerCase().includes(needle) ?? false)
  );
}

// A searchable select: a field-shaped trigger opens a portaled picker whose
// filter keeps the keyboard, moves a virtual highlight over the options with
// aria-activedescendant, chooses with Enter, and closes with Escape. Options
// may be flat or grouped; an unmatched query shows an EmptyState.
export default function Combobox(props: ComboboxProps) {
  const generatedId = createUniqueId();
  const listboxId = () => `${props.id ?? generatedId}-listbox`;
  const [open, setOpen] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [activeIndex, setActiveIndex] = createSignal(-1);
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>();
  const [inputEl, setInputEl] = createSignal<HTMLInputElement>();

  const flat = createMemo<FlatOption[]>(() => {
    const list: FlatOption[] = [];
    if (props.groups) {
      props.groups.forEach((group, groupIndex) => {
        const groupId = `${generatedId}-group-${groupIndex}`;
        for (const option of group.options) {
          list.push({ option, groupId, id: `${generatedId}-option-${list.length}` });
        }
      });
    } else {
      for (const option of props.items ?? []) {
        list.push({ option, id: `${generatedId}-option-${list.length}` });
      }
    }
    return list;
  });

  const selected = createMemo(() => flat().find((entry) => entry.option.value === props.value));

  const filtered = createMemo<FlatOption[]>(() => {
    const needle = query().trim().toLowerCase();
    if (needle === "") return flat();
    return flat().filter((entry) => matches(entry.option, needle));
  });

  const filteredGroups = createMemo<FilteredGroup[]>(() => {
    if (!props.groups) return [];
    return props.groups.flatMap((group, groupIndex) => {
      const id = `${generatedId}-group-${groupIndex}`;
      const entries = filtered().filter((entry) => entry.groupId === id);
      return entries.length > 0 ? [{ id, label: group.label, entries }] : [];
    });
  });

  const enabledIndexes = createMemo(() =>
    filtered().flatMap((entry, index) => (entry.option.disabled ? [] : [index])),
  );

  const activeEntry = (): FlatOption | undefined => {
    const index = activeIndex();
    return index < 0 ? undefined : filtered()[index];
  };

  const activeId = (): string | undefined => {
    const entry = activeEntry();
    return entry && !entry.option.disabled ? entry.id : undefined;
  };

  const displayText = () =>
    selected()?.option.label ?? (props.value !== "" ? props.value : (props.placeholder ?? ""));
  const showsPlaceholder = () => selected() === undefined && props.value === "";

  function syncActive(list: FlatOption[]): void {
    const selectedAt = list.findIndex(
      (entry) => entry.option.value === props.value && !entry.option.disabled,
    );
    if (selectedAt >= 0) {
      setActiveIndex(selectedAt);
      return;
    }
    setActiveIndex(list.findIndex((entry) => !entry.option.disabled));
  }

  function moveActive(delta: 1 | -1): void {
    const indexes = enabledIndexes();
    if (indexes.length === 0) return;
    const current = indexes.indexOf(activeIndex());
    const next =
      current < 0
        ? delta > 0
          ? 0
          : indexes.length - 1
        : (current + delta + indexes.length) % indexes.length;
    setActiveIndex(indexes[next] ?? -1);
  }

  function close(restoreFocus: boolean): void {
    setOpen(false);
    setQuery("");
    setActiveIndex(-1);
    props.onOpenChange?.(false);
    if (!restoreFocus) return;
    queueMicrotask(() => {
      // A press on another control already focused it; only take the keyboard
      // when the close left it on the page body or the removed filter field.
      const active = document.activeElement;
      const free = active === null || active === document.body || active === inputEl();
      if (free) trigger()?.focus();
    });
  }

  function openPanel(): void {
    if (props.disabled) return;
    setQuery("");
    syncActive(flat());
    setOpen(true);
    props.onOpenChange?.(true);
  }

  function toggle(): void {
    if (props.disabled) return;
    if (open()) close(true);
    else openPanel();
  }

  function pick(option: ComboboxOption): void {
    if (option.disabled) return;
    props.onChange(option.value);
    close(true);
  }

  function searchKeyDown(event: KeyboardEvent): void {
    // An input method owns keys while it composes.
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      moveActive(1);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      moveActive(-1);
      return;
    }
    if (event.key === "Home") {
      event.preventDefault();
      setActiveIndex(enabledIndexes()[0] ?? -1);
      return;
    }
    if (event.key === "End") {
      event.preventDefault();
      const indexes = enabledIndexes();
      setActiveIndex(indexes[indexes.length - 1] ?? -1);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      const entry = activeEntry();
      if (entry) pick(entry.option);
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close(true);
    }
  }

  // The filter field is the combobox that owns the virtual focus. SearchInput
  // predates these attributes, so they are kept in sync on its input element.
  createEffect(
    () => [inputEl(), listboxId(), props.describedBy, activeId(), filtered().length > 0] as const,
    ([input, controls, describedBy, active, hasOptions]) => {
      if (!input) return;
      input.setAttribute("role", "combobox");
      input.setAttribute("aria-autocomplete", "list");
      input.setAttribute("aria-expanded", "true");
      if (hasOptions) input.setAttribute("aria-controls", controls);
      else input.removeAttribute("aria-controls");
      if (describedBy) input.setAttribute("aria-describedby", describedBy);
      else input.removeAttribute("aria-describedby");
      if (active) input.setAttribute("aria-activedescendant", active);
      else input.removeAttribute("aria-activedescendant");
    },
  );

  // Opening lands the keyboard in the filter field once the portal is mounted.
  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      queueMicrotask(() => {
        const input = inputEl();
        if (input?.isConnected) input.focus();
      });
    },
  );

  // A list that shrinks or changes while open keeps a valid highlight.
  createEffect(
    () => [open(), enabledIndexes(), activeIndex()] as const,
    ([isOpen, indexes, current]) => {
      if (!isOpen) return;
      if (indexes.length === 0) {
        setActiveIndex(-1);
        return;
      }
      if (current >= 0 && indexes.includes(current)) return;
      setActiveIndex(indexes[0] ?? -1);
    },
  );

  // A long list scrolls the highlighted row into view without moving focus.
  createEffect(
    () => activeId(),
    (active) => {
      if (!active) return;
      queueMicrotask(() => {
        const row = document.getElementById(active);
        row?.scrollIntoView?.({ block: "nearest" });
      });
    },
  );

  function onPopoverClose(reason?: "escape" | "outside"): void {
    const active = document.activeElement;
    const restore =
      reason === "escape" || (active instanceof Node && active === inputEl()) || active === null;
    close(restore);
  }

  function optionRow(entry: FlatOption, index: () => number) {
    return (
      <button
        type="button"
        id={entry.id}
        role="option"
        class="combobox__option"
        tabindex={-1}
        aria-selected={entry.option.value === props.value ? "true" : "false"}
        aria-disabled={entry.option.disabled ? "true" : undefined}
        disabled={entry.option.disabled}
        data-active={activeIndex() === index() ? "true" : undefined}
        onMouseDown={(event) => event.preventDefault()}
        onMouseEnter={() => {
          if (!entry.option.disabled) setActiveIndex(index());
        }}
        onClick={() => pick(entry.option)}
      >
        <span class="combobox__option-label">{entry.option.label}</span>
        <Show when={entry.option.description}>
          {(description) => <span class="combobox__option-description">{description()}</span>}
        </Show>
        <Show when={entry.option.value === props.value}>
          <Icon name="check" size="sm" class="combobox__check" />
        </Show>
      </button>
    );
  }

  return (
    <div
      class={["combobox", props.readonly ? "combobox--readonly" : "", props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
    >
      <Show
        when={!props.readonly}
        fallback={<span class="combobox__readonly-value">{displayText()}</span>}
      >
        <Show when={props.name}>
          {(name) => <input type="hidden" name={name()} value={props.value} />}
        </Show>
        <button
          ref={setTrigger}
          class={["input", "combobox__trigger", props.triggerClass ?? ""].filter(Boolean).join(" ")}
          type="button"
          disabled={props.disabled}
          aria-label={props.label}
          aria-haspopup="dialog"
          aria-expanded={open() ? "true" : "false"}
          aria-controls={open() && filtered().length > 0 ? listboxId() : undefined}
          aria-describedby={props.describedBy}
          onClick={toggle}
        >
          <span
            class={["combobox__value", showsPlaceholder() ? "combobox__value--placeholder" : ""]
              .filter(Boolean)
              .join(" ")}
          >
            {displayText()}
          </span>
          <Icon name="chevron-down" size="sm" class="combobox__caret" />
        </button>
        <Popover
          anchor={trigger()}
          open={open()}
          onClose={onPopoverClose}
          align={props.align}
          minWidth={props.minWidth ?? 260}
          maxWidth={props.maxWidth ?? 360}
          role="dialog"
          label={props.label}
          class="combobox__popover"
        >
          <SearchInput
            ref={(element) => setInputEl(element)}
            value={query()}
            onInput={(value) => {
              setQuery(value);
              syncActive(filtered());
            }}
            onKeyDown={searchKeyDown}
            placeholder={props.searchPlaceholder ?? props.label}
            ariaLabel={props.searchPlaceholder ?? props.label}
            clearLabel={props.clearLabel}
            disabled={props.disabled}
          />
          <Show
            when={filtered().length > 0}
            fallback={
              <EmptyState
                title={
                  typeof props.emptyLabel === "function"
                    ? props.emptyLabel(query())
                    : props.emptyLabel
                }
                class="combobox__empty"
              />
            }
          >
            <div class="combobox__list" role="listbox" id={listboxId()} aria-label={props.label}>
              <Show
                when={props.groups}
                fallback={<For each={filtered()}>{(entry, index) => optionRow(entry, index)}</For>}
              >
                <For each={filteredGroups()}>
                  {(group) => (
                    // biome-ignore lint/a11y/useSemanticElements: a listbox groups its options with role="group", not a fieldset.
                    <div class="combobox__group" role="group" aria-labelledby={`${group.id}-label`}>
                      <div class="combobox__group-label" id={`${group.id}-label`}>
                        {group.label}
                      </div>
                      <For each={group.entries}>
                        {(entry) => optionRow(entry, () => filtered().indexOf(entry))}
                      </For>
                    </div>
                  )}
                </For>
              </Show>
            </div>
          </Show>
        </Popover>
      </Show>
    </div>
  );
}
