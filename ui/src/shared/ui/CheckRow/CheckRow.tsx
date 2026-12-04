import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

interface CheckRowProps {
  label: string;
  note?: string;
  name: string;
  checked: boolean;
  status: string;
  ariaLabel?: string;
  disabled?: boolean;
  rowClass?: "row" | "detail-row";
  onChange?: (checked: boolean) => void;
  children?: JSX.Element;
}

// One checkbox row across Settings and the Bot details: the label and note stay
// together, followed by the receiving control. A details row places the control
// beside the label and the note beneath both.
export default function CheckRow(props: CheckRowProps) {
  return (
    <div class={`check-row ${props.rowClass ?? "row"}`}>
      <div class="check-row__text">
        <span class="row__name">{props.label}</span>
        <Show when={props.note}>
          {(note) => <span class="row__meta check-row__note">{note()}</span>}
        </Show>
      </div>
      {props.onChange ? (
        <label class="check">
          <input
            type="checkbox"
            name={props.name}
            aria-label={props.ariaLabel ?? props.label}
            checked={props.checked}
            disabled={props.disabled}
            onChange={(event) => props.onChange?.(event.currentTarget.checked)}
          />
          <span>{props.status}</span>
        </label>
      ) : props.status ? (
        <span class="chip chip--default">{props.status}</span>
      ) : null}
      <Show when={props.children}>
        {(children) => <div class="check-row__feedback">{children()}</div>}
      </Show>
    </div>
  );
}
