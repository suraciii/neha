import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

import DetailRow from "@/shared/ui/DetailRow";

interface CheckRowProps {
  label: string;
  note?: string;
  name: string;
  checked: boolean;
  status: string;
  ariaLabel?: string;
  disabled?: boolean;
  onChange?: (checked: boolean) => void;
  children?: JSX.Element;
}

// One checkbox row: a DetailRow puts the label and its note on the shared left
// column and the control at the end of the shared right column, so Settings
// and the Bot details draw the same two-column rhythm.
export default function CheckRow(props: CheckRowProps) {
  return (
    <DetailRow label={props.label} note={props.note} class="check-row">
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
    </DetailRow>
  );
}
