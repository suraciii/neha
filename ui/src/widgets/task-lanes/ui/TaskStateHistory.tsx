import { For, Show } from "solid-js";
import type { Bot, TaskView, User } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { taskStateLabelKey, taskStateTone } from "@/shared/lib/domain";
import { dayLabel, isToday, timeOfDay } from "@/shared/lib/format";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import "./TaskStateHistory.css";

type TaskStateTransition = NonNullable<TaskView["state_history"]>[number];
type DeletedBot = { bot: string; name: string };

export interface TaskStateHistoryProps {
  /** The timeline returned by `task_show`; absent for pre-timeline Tasks. */
  history?: readonly TaskStateTransition[] | null;
  loading?: boolean;
  error?: string | null;
  onRetry?: () => void;
  // Names come from lists the surface already holds; no lookup request is made.
  bots?: readonly Pick<Bot, "id" | "name">[];
  users?: readonly Pick<User, "id" | "display_name">[];
  deletedBots?: readonly DeletedBot[];
  accountId?: string;
  // Controlled fold state; when omitted the Disclosure owns its own fold.
  open?: boolean;
  onToggle?: (open: boolean) => void;
  // Omit the entry entirely when there is nothing to show (for a surface that
  // already holds the full Task, such as the standalone Task dialog).
  hideWhenEmpty?: boolean;
  class?: string;
}

// The read-only state-change timeline shared by a Thread's Task bar and a
// Task dialog. It is collapsed by default, resolves names from lists the
// caller already holds, and degrades quietly when a pre-timeline Task has no
// recorded transitions.
export default function TaskStateHistory(props: TaskStateHistoryProps) {
  // `claimed` and `in_progress` share the user-facing label "In progress".
  // Keep the raw transition only when it carries a reason; otherwise it would
  // read as a noisy "In progress -> In progress" row.
  const entries = () =>
    (props.history ?? []).filter((entry) => {
      if (entry.from === undefined) return true;
      if (t(taskStateLabelKey(entry.from)) !== t(taskStateLabelKey(entry.to))) return true;
      return reasonText(entry) !== null;
    });
  const errorText = () => (props.error ?? "").trim();
  const visible = () =>
    !props.hideWhenEmpty || props.loading === true || errorText() !== "" || entries().length > 0;

  function sourceLabel(entry: TaskStateTransition): string {
    switch (entry.source) {
      case "runtime":
        return t("task.history.source.runtime");
      case "bot": {
        const actor = entry.actor;
        if (actor !== undefined) {
          const known = props.bots?.find((bot) => bot.id === actor);
          if (known !== undefined) return known.name;
          const deleted = props.deletedBots?.find((bot) => bot.bot === actor);
          if (deleted !== undefined) return t("group.botDeleted", { name: deleted.name });
        }
        return t("task.history.source.bot");
      }
      case "user": {
        const actor = entry.actor;
        if (actor === undefined) return t("task.history.source.member");
        if (props.accountId !== undefined && actor === props.accountId) {
          return t("task.history.source.you");
        }
        const known = props.users?.find((user) => user.id === actor);
        const name = known?.display_name.trim();
        return name !== undefined && name !== "" ? name : t("task.history.source.member");
      }
    }
  }

  function reasonText(entry: TaskStateTransition): string | null {
    const reason = entry.reason?.trim();
    if (reason !== undefined && reason !== "") return reason;
    if (entry.source === "user" && entry.from === "blocked" && entry.to === "in_progress") {
      return t("task.history.autoResumed");
    }
    return null;
  }

  function timeLabel(at: string): string {
    const date = new Date(at);
    if (Number.isNaN(date.getTime())) return "";
    const time = timeOfDay(at);
    return isToday(date) ? time : `${dayLabel(at, locale())} · ${time}`;
  }

  return (
    <Show when={visible()}>
      <Disclosure
        data-task-history="true"
        class={["task-state-history", props.class ?? ""].filter(Boolean).join(" ")}
        open={props.open}
        onToggle={props.onToggle}
        summaryClass="task-state-history__trigger"
        summary={<span class="task-state-history__title">{t("task.history")}</span>}
      >
        <Show
          when={props.loading === true}
          fallback={
            <Show
              when={errorText() !== ""}
              fallback={
                <Show
                  when={entries().length > 0}
                  fallback={<p class="task-state-history__empty">{t("task.history.empty")}</p>}
                >
                  <ol class="task-state-history__list">
                    <For each={entries()}>
                      {(entry) => (
                        <li class="task-state-history__item" data-history-seq={entry.seq}>
                          <div class="task-state-history__head">
                            <Show when={timeLabel(entry.at) !== ""}>
                              <time class="task-state-history__time" datetime={entry.at}>
                                {timeLabel(entry.at)}
                              </time>
                            </Show>
                            <span class="task-state-history__source">{sourceLabel(entry)}</span>
                            <span class="task-state-history__states">
                              <Show
                                when={
                                  entry.from !== undefined &&
                                  t(taskStateLabelKey(entry.from)) !==
                                    t(taskStateLabelKey(entry.to))
                                    ? entry.from
                                    : undefined
                                }
                              >
                                {(from) => (
                                  <>
                                    <Badge
                                      tone={taskStateTone(from())}
                                      class="task-state-history__state"
                                    >
                                      {t(taskStateLabelKey(from()))}
                                    </Badge>
                                    <span class="task-state-history__arrow" aria-hidden="true">
                                      →
                                    </span>
                                  </>
                                )}
                              </Show>
                              <Badge
                                tone={taskStateTone(entry.to)}
                                class="task-state-history__state"
                              >
                                {t(taskStateLabelKey(entry.to))}
                              </Badge>
                            </span>
                          </div>
                          <Show when={reasonText(entry)}>
                            {(reason) => <p class="task-state-history__reason">{reason()}</p>}
                          </Show>
                        </li>
                      )}
                    </For>
                  </ol>
                </Show>
              }
            >
              <div class="task-state-history__error" role="alert">
                <span>{errorText()}</span>
                <Show when={props.onRetry}>
                  <Button
                    variant="quiet"
                    size="sm"
                    class="task-state-history__retry"
                    onClick={() => props.onRetry?.()}
                  >
                    {t("task.retry")}
                  </Button>
                </Show>
              </div>
            </Show>
          }
        >
          <p class="task-state-history__status" role="status">
            {t("common.loading")}
          </p>
        </Show>
      </Disclosure>
    </Show>
  );
}
