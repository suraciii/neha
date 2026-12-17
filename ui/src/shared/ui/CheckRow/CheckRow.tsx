import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

import Badge from "@/shared/ui/Badge";
import DetailRow from "@/shared/ui/DetailRow";
import Switch from "@/shared/ui/Switch";
import "./CheckRow.css";

interface CheckRowProps {
  label: string;
  note?: string;
  name: string;
  checked: boolean;
  status: string;
  showStatus?: boolean;
  ariaLabel?: string;
  disabled?: boolean;
  inputRef?: (element: HTMLInputElement) => void;
  onChange?: (checked: boolean) => void;
  children?: JSX.Element;
}

// One switch row: a DetailRow puts the label and its note across the readable
// left column and the monochrome switch end-aligned on the right, so Settings
// and Bot details share one instant-apply toggle grammar. The readable status
// travels in the shared Badge, and the row drops the switch when the setting
// is read-only and only a status remains.
export default function CheckRow(props: CheckRowProps) {
  const statusBadge = () => (
    <Show when={props.status}>{(status) => <Badge tone="subtle">{status()}</Badge>}</Show>
  );

  return (
    <DetailRow label={props.label} note={props.note} class="detail-row--inline check-row">
      <Show when={props.onChange} fallback={statusBadge()}>
        <Switch
          name={props.name}
          ref={props.inputRef}
          checked={props.checked}
          disabled={props.disabled}
          ariaLabel={props.ariaLabel ?? props.label}
          onChange={(checked) => props.onChange?.(checked)}
        >
          <Show when={props.showStatus}>{statusBadge()}</Show>
        </Switch>
      </Show>
      <Show when={props.children}>
        {(children) => <div class="check-row__feedback">{children()}</div>}
      </Show>
    </DetailRow>
  );
}
