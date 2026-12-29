import { createEffect, createMemo, For, Show } from "solid-js";
import Icon, { type IconName } from "@/shared/ui/Icon";
import "./SegmentedControl.css";

// A compact switch between a small fixed set of views or options: a 32px sunken
// track (40px on a phone) whose items share equal width. The chosen item carries
// the roving tab stop; the arrow keys, Home, and End move focus and selection
// together. A caller may offer a deselect path through `onClear`; without it the
// control always keeps one choice. Anything above four choices belongs in a
// different control.
export interface SegmentedItem<T extends string> {
  value: T;
  label: string;
  count?: number;
  icon?: IconName;
  // A 6px status dot after the label; the dot's meaning belongs in dotLabel so
  // assistive technology receives the state in words as well as color.
  dot?: "default" | "waiting";
  dotLabel?: string;
  disabled?: boolean;
}

export default function SegmentedControl<T extends string>(props: {
  items: SegmentedItem<T>[];
  value: T;
  label: string;
  ariaLabel?: string;
  class?: string;
  disabled?: boolean;
  onChange: (value: T) => void;
  // Clicking the item that already holds the value clears the choice instead
  // of re-choosing it. The control still renders the value it is given: a
  // cleared value matches no item and leaves the group's one Tab stop on the
  // first usable item.
  onClear?: () => void;
}) {
  let group: HTMLFieldSetElement | undefined;

  // Key rendered buttons by option value so reactive label or count updates
  // keep the same button DOM nodes and never drop keyboard focus.
  const values = createMemo((prev?: T[]) => {
    const next = props.items.map((item) => item.value);
    if (
      prev &&
      prev.length === next.length &&
      prev.every((value, index) => value === next[index])
    ) {
      return prev;
    }
    return next;
  });

  // The design system keeps this control to four peers. Warn once for each new
  // set of option values rather than on every render.
  const signature = createMemo(() => props.items.map((item) => item.value).join("\u0000"));
  const warned = new Set<string>();
  createEffect(
    () => ({ key: signature(), count: props.items.length }),
    ({ key, count }) => {
      if (!import.meta.env.DEV || count <= 4 || warned.has(key)) return;
      warned.add(key);
      console.warn(
        "SegmentedControl supports at most 4 items; use another control for more choices.",
      );
    },
  );

  // A value the options no longer hold leaves no selected item; the first
  // usable item keeps the group reachable with one Tab stop.
  const tabStop = createMemo(() => {
    if (props.items.some((item) => item.value === props.value && !item.disabled)) {
      return props.value;
    }
    return props.items.find((item) => !props.disabled && !item.disabled)?.value;
  });

  function onKeyDown(event: KeyboardEvent) {
    if (event.defaultPrevented || event.isComposing) return;
    const buttons = Array.from(
      group?.querySelectorAll<HTMLButtonElement>(".segmented__item:not(:disabled)") ?? [],
    );
    if (buttons.length <= 1) return;
    const origin =
      event.target instanceof Element
        ? event.target.closest<HTMLButtonElement>(".segmented__item")
        : null;
    const focused = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const at = origin !== null && buttons.includes(origin) ? buttons.indexOf(origin) : focused;
    if (at < 0) return;
    let next = -1;
    if (event.key === "ArrowRight") next = (at + 1) % buttons.length;
    else if (event.key === "ArrowLeft") next = (at - 1 + buttons.length) % buttons.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = buttons.length - 1;
    if (next < 0 || next === at) return;
    event.preventDefault();
    const target = buttons[next];
    target?.focus();
    const chosen = target?.dataset.value as T | undefined;
    if (chosen !== undefined) props.onChange(chosen);
  }

  return (
    <fieldset
      ref={(element) => {
        group = element;
      }}
      class={["segmented", props.class ?? ""].filter(Boolean).join(" ")}
      aria-label={props.ariaLabel ?? props.label}
      onKeyDown={onKeyDown}
    >
      <For each={values()}>
        {(value) => {
          const item = () => props.items.find((entry) => entry.value === value);
          return (
            <Show when={item()}>
              {(current) => (
                <button
                  class="segmented__item"
                  type="button"
                  data-value={value}
                  disabled={props.disabled || current().disabled}
                  aria-pressed={props.value === value ? "true" : "false"}
                  aria-label={
                    current().dotLabel ? `${current().label} — ${current().dotLabel}` : undefined
                  }
                  tabindex={tabStop() === value ? 0 : -1}
                  onClick={() => {
                    if (props.value === value && props.onClear) props.onClear();
                    else props.onChange(value);
                  }}
                >
                  <Show when={current().icon}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
                  {current().label}
                  <Show when={current().count !== undefined}>
                    <span class="chip__count">{current().count}</span>
                  </Show>
                  <Show when={current().dot}>
                    {(dot) => (
                      <span class={`segmented__dot segmented__dot--${dot()}`} aria-hidden="true" />
                    )}
                  </Show>
                </button>
              )}
            </Show>
          );
        }}
      </For>
    </fieldset>
  );
}
