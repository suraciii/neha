import { createMemo, For, Show } from "solid-js";
import Icon, { type IconName } from "@/shared/ui/Icon";

// A compact switch between a small fixed set of views or options: a 32px sunken
// track (40px on a phone) whose items share equal width.
export interface SegmentedItem<T extends string> {
  value: T;
  label: string;
  count?: number;
  icon?: IconName;
  disabled?: boolean;
}

export default function SegmentedControl<T extends string>(props: {
  items: SegmentedItem<T>[];
  value: T;
  label: string;
  class?: string;
  disabled?: boolean;
  onChange: (value: T) => void;
}) {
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

  return (
    <fieldset
      class={["segmented", props.class ?? ""].filter(Boolean).join(" ")}
      aria-label={props.label}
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
                  disabled={props.disabled || current().disabled}
                  aria-pressed={props.value === value ? "true" : "false"}
                  onClick={() => props.onChange(value)}
                >
                  <Show when={current().icon}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
                  {current().label}
                  <Show when={current().count !== undefined}>
                    <span class="chip__count">{current().count}</span>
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
