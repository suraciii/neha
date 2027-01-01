import { Show } from "solid-js";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import ThreadTaskStatus from "./ThreadTaskStatus";
import type { ThreadTaskPresentation } from "./threadTaskPresentation";

export interface ThreadTaskNoticeAction {
  labelKey: MessageKey;
  onClick: () => void;
  disabled?: boolean;
  tone?: "primary" | "quiet";
}

export interface ThreadTaskNoticeProps {
  presentation: ThreadTaskPresentation;
  taskId?: string;
  kind: "notice" | "fallback";
  // The conditional row's single direct action (Retry or Start). The fallback
  // row never receives one.
  action?: ThreadTaskNoticeAction;
}

// A single-line Task row: the 44px conditional notice (blocked, failed, draft)
// or the 36px phone no-root fallback. It holds at most one direct action, and
// the reason is the only shrinkable text.
export default function ThreadTaskNotice(props: ThreadTaskNoticeProps) {
  return (
    <div
      class="thread-view__task-bar"
      data-kind={props.kind}
      data-task-state={props.presentation.state}
      data-thread-task={props.taskId}
    >
      <ThreadTaskStatus presentation={props.presentation} />
      <Show when={props.presentation.reason}>
        {(reason) => (
          <>
            <span class="sep" aria-hidden="true">
              ·
            </span>
            <span class="thread-view__task-note">{reason()}</span>
          </>
        )}
      </Show>
      <Show when={props.action}>
        {(action) => (
          <Button
            variant={action().tone === "quiet" ? "quiet" : "primary"}
            size="sm"
            class="thread-view__task-action"
            disabled={props.action?.disabled}
            onClick={() => props.action?.onClick()}
          >
            <span>{t(action().labelKey)}</span>
          </Button>
        )}
      </Show>
    </div>
  );
}
