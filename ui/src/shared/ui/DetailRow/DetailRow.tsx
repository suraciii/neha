import type { JSX } from "@solidjs/web";
import "./DetailRow.css";

// One hairline-separated line: a label (and optional note) on the left, the
// value or control end-aligned on the right. A details surface is a list of
// these, never a stack of cards.
export default function DetailRow(props: {
  label: string;
  note?: string;
  labelId?: string;
  class?: string;
  children?: JSX.Element;
}) {
  return (
    <div class={["detail-row", props.class ?? ""].filter(Boolean).join(" ")}>
      <div class="detail-row__head">
        <span class="detail-row__label" id={props.labelId}>
          {props.label}
        </span>
        {props.note ? <span class="detail-row__note">{props.note}</span> : null}
      </div>
      <div class="detail-row__value">{props.children}</div>
    </div>
  );
}
