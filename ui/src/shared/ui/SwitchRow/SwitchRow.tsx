import type { JSX } from "@solidjs/web";
import { children, Show } from "solid-js";

import Badge from "@/shared/ui/Badge";
import DetailRow from "@/shared/ui/DetailRow";
import Switch from "@/shared/ui/Switch";
import "./SwitchRow.css";

export interface SwitchRowProps {
  label: string;
  note?: string;
  name: string;
  checked: boolean;
  status: string;
  showStatus?: boolean;
  ariaLabel?: string;
  disabled?: boolean;
  class?: string;
  inputRef?: (element: HTMLInputElement) => void;
  /** Render the read-only state as plain text instead of a status Badge. */
  plainStatus?: boolean;
  onChange?: (checked: boolean) => void;
  children?: JSX.Element;
}

// One instant-apply switch row: a DetailRow puts the label and its note across
// the readable left column and the monochrome Switch end-aligned on the right,
// so Settings and Bot details share one toggle grammar. The readable status
// travels in the shared Badge, and the row drops the switch when read-only.
export default function SwitchRow(props: SwitchRowProps) {
  const feedback = children(() => props.children);
  const hasFeedback = () => feedback.toArray().length > 0;
  const statusBadge = () => (
    <Show when={props.status}>{(status) => <Badge tone="subtle">{status()}</Badge>}</Show>
  );

  return (
    <DetailRow
      label={props.label}
      note={props.note}
      class={["detail-row--inline", "switch-row", props.class ?? ""].filter(Boolean).join(" ")}
      feedback={
        <Show when={hasFeedback()}>
          <div class="switch-row__feedback">{feedback()}</div>
        </Show>
      }
    >
      <Show
        when={props.onChange}
        fallback={
          <Show when={props.plainStatus} fallback={statusBadge()}>
            <Show when={props.status}>
              <span class="switch-row__text">{props.status}</span>
            </Show>
          </Show>
        }
      >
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
    </DetailRow>
  );
}
