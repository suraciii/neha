import { Show } from "solid-js";

// One row of the details: a label, the explanation the User reads once, and the
// value or control the row is about. The panel never puts a card in a card, so
// a row is a hairline-separated line rather than a raised block.
export default function Row(props: {
  label: string;
  note?: string;
  inline?: boolean;
  children: unknown;
}) {
  return (
    <div class={`detail-row${props.inline ? " detail-row--inline" : ""}`}>
      <div class="detail-row__head">
        <span class="detail-row__label">{props.label}</span>
        <Show when={props.note}>
          <span class="detail-row__note">{props.note}</span>
        </Show>
      </div>
      <div class="detail-row__value">{props.children as never}</div>
    </div>
  );
}
