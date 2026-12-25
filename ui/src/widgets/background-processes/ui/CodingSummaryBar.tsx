import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { CodingEntry } from "@/shared/lib/computers";
import Icon from "@/shared/ui/Icon";
import "./CodingSummaryBar.css";

export interface CodingSummaryBarProps {
  /** The running conversations in the Chat's scope. */
  entries: CodingEntry[];
  /** Opens the whole-scope directory for two or more running conversations. */
  onOpen: () => void;
  /** Opens the one running conversation directly. */
  onOpenEntry: (entry: CodingEntry) => void;
}

// The one summary line under a Chat's title: nothing with no running work, one
// direct entry with one conversation, and the whole-scope directory otherwise.
export function CodingSummaryBar(props: CodingSummaryBarProps) {
  return (
    <Show when={props.entries.length > 0}>
      <button
        type="button"
        class="coding-summary"
        onClick={() => {
          const entries = props.entries;
          const first = entries[0];
          if (first === undefined) return;
          if (entries.length === 1) props.onOpenEntry(first);
          else props.onOpen();
        }}
      >
        <Icon name="coding" size="sm" class="coding-summary__icon" />
        <span class="coding-summary__label">{t("chat.coding.entry")}</span>
        <Show when={props.entries.length === 1}>
          <span class="coding-summary__title">{props.entries[0]?.title}</span>
          <span class="coding-summary__state">{t("chat.coding.running")}</span>
        </Show>
        <Show when={props.entries.length > 1}>
          <span class="coding-summary__state">
            {t("chat.coding.count", { count: props.entries.length })}
          </span>
        </Show>
        <Icon name="chevron-right" size="sm" class="coding-summary__chevron" />
      </button>
    </Show>
  );
}
