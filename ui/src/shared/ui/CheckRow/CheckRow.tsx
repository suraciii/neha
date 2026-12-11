import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

import DetailRow from "@/shared/ui/DetailRow";

interface CheckRowProps {
  label: string;
  note?: string;
  name: string;
  checked: boolean;
  status: string;
  showStatus?: boolean;
  ariaLabel?: string;
  disabled?: boolean;
  onChange?: (checked: boolean) => void;
  children?: JSX.Element;
}

// One switch row: a DetailRow puts the label and its note across the readable
// left column and the monochrome switch end-aligned on the right, so Settings
// and Bot details share one instant-apply toggle grammar.
export default function CheckRow(props: CheckRowProps) {
  return (
    <DetailRow label={props.label} note={props.note} class="detail-row--inline check-row">
      {props.onChange ? (
        <label class="switch">
          <input
            class="switch__input"
            type="checkbox"
            role="switch"
            aria-checked={props.checked ? "true" : "false"}
            name={props.name}
            aria-label={props.ariaLabel ?? props.label}
            checked={props.checked}
            disabled={props.disabled}
            onChange={(event) => props.onChange?.(event.currentTarget.checked)}
          />
          <span class="switch__track" aria-hidden="true">
            <span class="switch__thumb" />
          </span>
          <Show when={props.showStatus && props.status}>
            <span class="switch__status">{props.status}</span>
          </Show>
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
