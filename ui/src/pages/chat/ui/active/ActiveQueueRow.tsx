import type { Accessor } from "solid-js";
import { Show } from "solid-js";
import type { BotActiveRunsResult, RunProgress } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { activeCounts } from "../../model/activeWork";
import "./ActiveWork.css";

// The one-line queue row above the composer: a clock or offline mark, the
// queue's compact reason, and a chevron into the Bot's active work. It opens
// the shared worklist rather than carrying management actions itself.
export default function ActiveQueueRow(props: {
  queue: Accessor<RunProgress | null>;
  botName: Accessor<string | null>;
  multiBot: Accessor<boolean>;
  uncertain: Accessor<boolean>;
  activeWork: Accessor<BotActiveRunsResult | null>;
  onOpen: (trigger: HTMLElement) => void;
}) {
  const state = () => {
    const queue = props.queue();
    if (queue === null || queue.status !== "queued") return null;
    if (props.uncertain()) {
      return { icon: "wifi-off" as const, text: t("active.offline") };
    }
    const ahead = Math.max((queue.position ?? 1) - 1, 0);
    if (ahead > 0) {
      return {
        icon: "clock" as const,
        text: t("active.queue.ahead", { count: ahead }),
      };
    }
    const data = props.activeWork();
    const counts = data === null ? null : activeCounts(data);
    const ratio =
      counts !== null && (counts.busy || queue.busyElsewhere === true) && counts.limit > 0
        ? counts.ratio
        : null;
    const name = props.botName()?.trim() ?? "";
    if (props.multiBot() && name !== "") {
      return {
        icon: "clock" as const,
        text:
          ratio === null
            ? t("active.queue.group_plain", { name })
            : t("active.queue.group", { name, ratio }),
      };
    }
    return {
      icon: "clock" as const,
      text: ratio === null ? t("active.count.queued") : t("active.queue.private", { ratio }),
    };
  };
  return (
    <Show when={state()}>
      {(row) => (
        <button
          type="button"
          class="composer__queue active-queue-row"
          onClick={(event) => props.onOpen(event.currentTarget)}
        >
          <Icon name={row().icon} size="sm" />
          <span>{row().text}</span>
          <Icon name="chevron-right" size="sm" />
        </button>
      )}
    </Show>
  );
}
