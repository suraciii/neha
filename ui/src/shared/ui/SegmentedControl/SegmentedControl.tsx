// A compact switch between the views of one stream: a 32px sunken track (40px
// on a phone) whose items share equal width.
export interface SegmentedItem<T extends string> {
  value: T;
  label: string;
  count?: number;
}

export default function SegmentedControl<T extends string>(props: {
  items: SegmentedItem<T>[];
  value: T;
  label: string;
  onChange: (value: T) => void;
}) {
  return (
    <fieldset class="segmented" aria-label={props.label}>
      {props.items.map((item) => (
        <button
          class="segmented__item"
          type="button"
          aria-pressed={props.value === item.value ? "true" : "false"}
          onClick={() => props.onChange(item.value)}
        >
          {item.label}
          {item.count !== undefined ? <span class="chip__count">{item.count}</span> : null}
        </button>
      ))}
    </fieldset>
  );
}
