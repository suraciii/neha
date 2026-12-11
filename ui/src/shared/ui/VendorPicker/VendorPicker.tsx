import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import "./VendorPicker.css";

export interface VendorOption {
  value: string;
  label: string;
  meta?: string;
}

// A searchable combobox for long catalog vendor lists (dozens of entries):
// renders the same 40px field surface as a native select, then opens a
// portaled dialog popover with live filtering and keyboard navigation.
export default function VendorPicker(props: {
  options: VendorOption[];
  value: string;
  name?: string;
  emptyLabel?: string;
  ariaLabel?: string;
  searchPlaceholder?: string;
  disabled?: boolean;
  onChange: (value: string) => void;
}) {
  const [open, setOpen] = createSignal(false);
  const [query, setQuery] = createSignal("");
  let trigger: HTMLButtonElement | undefined;
  let searchInput: HTMLInputElement | undefined;
  let list: HTMLDivElement | undefined;

  const searchLabel = () => props.searchPlaceholder ?? t("settings.models.quick.search");

  const selectedLabel = createMemo(() => {
    if (props.value === "" && props.emptyLabel) return props.emptyLabel;
    const hit = props.options.find((option) => option.value === props.value);
    if (!hit) return props.emptyLabel ?? props.value;
    return hit.meta ? `${hit.label} (${hit.meta})` : hit.label;
  });

  const filtered = createMemo(() => {
    const needle = query().trim().toLowerCase();
    if (!needle) return props.options;
    return props.options.filter(
      (option) =>
        option.label.toLowerCase().includes(needle) || option.value.toLowerCase().includes(needle),
    );
  });

  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      setQuery("");
      // Runs after Show mounts the Portal and Popover claims data-focus-owner
      // so the modal focus trap accepts the search input.
      queueMicrotask(() => searchInput?.focus());
    },
  );

  function close(restoreFocus: boolean): void {
    setOpen(false);
    if (restoreFocus) queueMicrotask(() => trigger?.focus());
  }

  function toggle(): void {
    if (props.disabled) return;
    setOpen(!open());
  }

  function pick(value: string): void {
    props.onChange(value);
    close(true);
  }

  function optionButtons(): HTMLButtonElement[] {
    return Array.from(list?.querySelectorAll<HTMLButtonElement>('[role="option"]') ?? []);
  }

  function onSearchKeyDown(event: KeyboardEvent): void {
    if (event.key === "ArrowDown") {
      const first = optionButtons()[0];
      if (!first) return;
      event.preventDefault();
      first.focus();
      return;
    }
    if (event.key === "Enter") {
      const items = filtered();
      if (items.length === 1 && items[0]) {
        event.preventDefault();
        pick(items[0].value);
      }
    }
  }

  function onListKeyDown(event: KeyboardEvent): void {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const buttons = optionButtons();
    if (buttons.length === 0) return;
    const active = document.activeElement as HTMLButtonElement | null;
    const index = active ? buttons.indexOf(active) : -1;
    if (index === -1) return;
    event.preventDefault();
    if (event.key === "ArrowDown") {
      buttons[Math.min(index + 1, buttons.length - 1)]?.focus();
    } else if (index === 0) {
      searchInput?.focus();
    } else {
      buttons[index - 1]?.focus();
    }
  }

  return (
    <div class="vendor-picker">
      <Show when={props.name}>
        {(name) => <input type="hidden" name={name()} value={props.value} />}
      </Show>
      <button
        ref={trigger}
        class="input vendor-picker__trigger"
        type="button"
        disabled={props.disabled}
        aria-label={props.ariaLabel}
        aria-haspopup="dialog"
        aria-expanded={open() ? "true" : "false"}
        onClick={toggle}
      >
        <span class="vendor-picker__value">{selectedLabel()}</span>
        <Icon name="chevron-down" size="sm" class="vendor-picker__caret" />
      </button>
      <Popover
        anchor={trigger}
        open={open()}
        onClose={() => {
          const popoverFocused =
            document.activeElement !== null &&
            (document.activeElement === searchInput ||
              Boolean(list?.contains(document.activeElement)));
          close(popoverFocused);
        }}
        align="start"
        minWidth={260}
        maxWidth={360}
        role="dialog"
        label={props.ariaLabel}
        class="vendor-picker__popover"
      >
        <div class="vendor-picker__search">
          <Icon name="search" size="sm" />
          <input
            ref={searchInput}
            class="vendor-picker__input"
            type="search"
            autocomplete="off"
            aria-label={searchLabel()}
            placeholder={searchLabel()}
            value={query()}
            onInput={(event) => setQuery(event.currentTarget.value)}
            onKeyDown={onSearchKeyDown}
          />
        </div>
        <div
          ref={list}
          class="vendor-picker__list"
          role="listbox"
          aria-label={props.ariaLabel}
          onKeyDown={onListKeyDown}
        >
          <Show when={props.emptyLabel && query().trim() === ""}>
            <button
              class="vendor-picker__option"
              type="button"
              role="option"
              aria-selected={props.value === "" ? "true" : "false"}
              onClick={() => pick("")}
            >
              <span class="vendor-picker__option-label">{props.emptyLabel}</span>
              <Show when={props.value === ""}>
                <Icon name="check" size="sm" class="vendor-picker__check" />
              </Show>
            </button>
          </Show>
          <For each={filtered()}>
            {(option) => (
              <button
                class="vendor-picker__option"
                type="button"
                role="option"
                aria-selected={props.value === option.value ? "true" : "false"}
                onClick={() => pick(option.value)}
              >
                <span class="vendor-picker__option-label">{option.label}</span>
                <Show when={option.meta}>
                  {(meta) => <span class="vendor-picker__option-meta">{meta()}</span>}
                </Show>
                <Show when={props.value === option.value}>
                  <Icon name="check" size="sm" class="vendor-picker__check" />
                </Show>
              </button>
            )}
          </For>
        </div>
        <Show when={query().trim() !== "" && filtered().length === 0}>
          <p class="vendor-picker__empty" role="status">
            {t("search.empty", { query: query().trim() })}
          </p>
        </Show>
      </Popover>
    </div>
  );
}
