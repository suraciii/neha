import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import type { ThreadTaskPresentation } from "./threadTaskPresentation";

export interface ThreadTaskStatusProps {
  presentation: ThreadTaskPresentation;
  taskId?: string;
  class?: string;
}

// The one task status mark: a span carrying an optional decorative icon and
// the status word. Placement and color live on its parent.
export default function ThreadTaskStatus(props: ThreadTaskStatusProps) {
  const className = () =>
    [
      "thread-task-status",
      props.presentation.tone === "danger" ? "thread-task-status--danger" : "",
      props.presentation.tone === "quiet" ? "thread-task-status--quiet" : "",
      props.class ?? "",
    ]
      .filter(Boolean)
      .join(" ");
  return (
    <span
      class={className()}
      data-task-status={props.presentation.state}
      data-thread-task={props.taskId}
    >
      <Show when={props.presentation.icon}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
      {t(
        props.presentation.labelKey,
        props.presentation.age === undefined ? undefined : { time: props.presentation.age },
      )}
    </span>
  );
}
