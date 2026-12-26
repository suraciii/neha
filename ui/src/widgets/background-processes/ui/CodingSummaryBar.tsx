import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import { type CodingEntry, processNotifiesOnExitOnly } from "@/shared/lib/computers";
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

function singleEntryExitOnly(entry: CodingEntry | undefined): boolean {
  if (entry === undefined) return false;
  const focused = entry.turns[entry.focusIndex];
  const runningTurn =
    focused?.status === "running" ? focused : entry.turns.find((turn) => turn.status === "running");
  return runningTurn !== undefined && processNotifiesOnExitOnly(runningTurn);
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
          <span class="coding-summary__state">
            {t(
              singleEntryExitOnly(props.entries[0])
                ? "chat.coding.exitOnly"
                : "chat.coding.running",
            )}
          </span>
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
