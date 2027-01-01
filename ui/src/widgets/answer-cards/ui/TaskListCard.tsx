import { createMemo, createSignal, createUniqueId, For, onCleanup, Show } from "solid-js";
import type { Card, TaskStatusEntryHydration, TaskStatusHydration } from "@/shared/api";
import { t } from "@/shared/i18n";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import {
  activeWaitPointer,
  deriveTaskStatusPresentation,
  fallbackListItemEntry,
  listVisibleCount,
  parseTaskListCardInput,
  resolveTaskStatusRowReason,
  shouldShowArchivedTag,
  shouldShowAssignee,
  shouldShowListFooter,
  sortTaskStatusListItems,
  TASK_LIST_ALL_VISIBLE,
  TASK_LIST_FOLD_VISIBLE,
  type TaskListCardInput,
  type TaskListCardItem,
  taskListCardHasEmptyItems,
  taskStatusWord,
} from "../model/taskStatusCard";
import type { TaskOpenWaitFocus } from "./TaskRefCard";
import { TaskStatusIcon } from "./TaskRefCard";
import type { TaskRefCardReference } from "./taskRefCardReference";
import "./TaskStatusCard.css";

export interface TaskListCardProps {
  card: Card;
  hydration?: TaskStatusHydration | null;
  onOpen?: (
    reference: TaskRefCardReference,
    waitFocus?: TaskOpenWaitFocus,
  ) => Promise<string | null> | string | null;
  onViewAll?: (input: TaskListCardInput) => Promise<string | null> | string | null;
}

interface ListRow {
  item: TaskListCardItem;
  entry: TaskStatusEntryHydration;
}

function hydrationKey(
  kind: "task" | "thread",
  task: string | undefined,
  group: string,
  thread: string,
) {
  return kind === "task" ? `task:${task ?? ""}` : `thread:${group}:${thread}`;
}

function entryKey(entry: TaskStatusEntryHydration) {
  return entry.kind === "task"
    ? `task:${entry.task ?? ""}`
    : `thread:${entry.group}:${entry.thread}`;
}

export default function TaskListCard(props: TaskListCardProps) {
  const parsed = createMemo(() => parseTaskListCardInput(props.card));
  const [expanded, setExpanded] = createSignal(false);
  const [opening, setOpening] = createSignal<string | null>(null);
  const [notice, setNotice] = createSignal<string | null>(null);
  const listId = createUniqueId();
  let disposed = false;
  onCleanup(() => {
    disposed = true;
  });

  const rows = createMemo<ListRow[]>(() => {
    const input = parsed();
    if (!input) return [];
    const hydration = props.hydration;
    const entries = new Map<string, TaskStatusEntryHydration>();
    if (hydration) {
      for (const entry of hydration.items) entries.set(entryKey(entry), entry);
    }
    const result: ListRow[] = [];
    for (const item of input.items) {
      const key = hydrationKey(item.kind, item.task, item.group, item.thread);
      const entry = hydration ? entries.get(key) : undefined;
      if (hydration && !entry) continue;
      result.push({ item, entry: entry ?? fallbackListItemEntry(item) });
    }
    return result;
  });
  const sorted = createMemo(() => {
    const input = parsed();
    if (!input) return [];
    return sortTaskStatusListItems(rows(), { preserveOrder: input.preserve_order });
  });
  const visible = createMemo(() => {
    const input = parsed();
    if (!input) return [];
    const all = sorted();
    return all.slice(0, listVisibleCount(all.length, expanded()));
  });
  const groups = createMemo(() => new Set(rows().map((row) => row.entry.group)));
  const sameGroupLabel = () => {
    const all = rows();
    if (all.length === 0) return "";
    const group = all[0]?.entry.group;
    if (!all.every((row) => row.entry.group === group)) return "";
    return all[0]?.entry.group_name.trim() ?? "";
  };
  const footer = () => {
    const input = parsed();
    if (!input) return false;
    return shouldShowListFooter(input.total_count, rows().length);
  };

  async function openRow(row: ListRow): Promise<void> {
    if (!props.onOpen || opening() !== null) return;
    const input = parsed();
    if (!input) return;
    const reference: TaskRefCardReference = {
      task: row.item.task ?? "",
      group: row.item.group,
      thread: row.item.thread,
      title: row.entry.title.trim() || row.item.title,
      state: row.item.state ?? row.entry.state ?? "ready",
    };
    setOpening(entryKey(row.entry));
    setNotice(null);
    try {
      const said = await Promise.resolve(props.onOpen(reference, activeWaitPointer(row.entry)));
      if (disposed) return;
      if (typeof said === "string" && said !== "") setNotice(said);
    } catch {
      if (disposed) return;
      setNotice(t("taskStatus.unavailable"));
    } finally {
      if (!disposed) setOpening(null);
    }
  }

  async function openAll(): Promise<void> {
    const input = parsed();
    if (!input || !props.onViewAll) return;
    setNotice(null);
    try {
      const displayed = rows().map((row) => row.item);
      const said = await Promise.resolve(
        props.onViewAll(displayed.length > 0 ? { ...input, items: displayed } : input),
      );
      if (disposed) return;
      if (typeof said === "string" && said !== "") setNotice(said);
    } catch {
      if (disposed) return;
      setNotice(t("taskStatus.unavailable"));
    }
  }

  return (
    <Show when={props.hydration?.hidden !== true && !taskListCardHasEmptyItems(props.card)}>
      <Show when={parsed()} fallback={<CardPlaceholder kind={props.card.kind} />}>
        {(input) => (
          <Show when={rows().length > 0}>
            <article class="task-status-card task-status-card--list">
              <h2 class="task-status-card__heading">{input().title}</h2>
              <ul id={listId} class="task-status-card__list">
                <For each={visible()}>
                  {(row) => {
                    const derived = createMemo(() =>
                      deriveTaskStatusPresentation(row.entry, "list"),
                    );
                    const reason = () =>
                      resolveTaskStatusRowReason(row.entry, {
                        note: row.item.note,
                        note_state: row.item.note_state,
                        state: row.item.state,
                      });
                    const showAssignee = () =>
                      shouldShowAssignee({
                        layout: "list",
                        entry: row.entry,
                        groupBotCount: row.entry.group_bot_count,
                        sameGroupAssigneeIds: rows()
                          .filter(
                            (candidate) =>
                              candidate.entry.group === row.entry.group &&
                              candidate.entry.assignee_id !== undefined &&
                              candidate.entry.state !== "completed" &&
                              candidate.entry.state !== "failed" &&
                              candidate.entry.state !== "canceled",
                          )
                          .map((candidate) => candidate.entry.assignee_id as string),
                      });
                    const title = () => row.entry.title.trim() || row.item.title;
                    return (
                      <li class="task-status-card__item">
                        <button
                          type="button"
                          class="tsc-row tsc-row--list"
                          data-task-status={derived().stateKey}
                          aria-label={t(
                            row.item.kind === "task"
                              ? "taskStatus.aria.openTask"
                              : "taskStatus.aria.openThread",
                            { title: title() },
                          )}
                          aria-busy={opening() === entryKey(row.entry) ? "true" : "false"}
                          onClick={() => void openRow(row)}
                        >
                          <span class="task-status-card__body">
                            <span class="task-status-card__title">{title()}</span>
                            <span class="task-status-card__state-line">
                              <span
                                class={`task-status-card__state task-status-card__state--${derived().tone}`}
                              >
                                <TaskStatusIcon icon={derived().icon} />
                                {taskStatusWord(derived())}
                              </span>
                              <Show when={showAssignee() && row.entry.assignee_name}>
                                {(name) => <span class="task-status-card__meta">{name()}</span>}
                              </Show>
                              <Show when={groups().size > 1 && row.entry.group_name.trim() !== ""}>
                                <span class="task-status-card__meta">{row.entry.group_name}</span>
                              </Show>
                              <Show when={shouldShowArchivedTag(row.entry)}>
                                <span class="task-status-card__meta">
                                  · {t("taskStatus.archived")}
                                </span>
                              </Show>
                            </span>
                            <Show when={reason()}>
                              {(line) => <span class="task-status-card__reason">{line()}</span>}
                            </Show>
                          </span>
                          <Icon name="chevron-right" size="sm" class="task-status-card__chevron" />
                        </button>
                      </li>
                    );
                  }}
                </For>
              </ul>
              <Show when={rows().length > TASK_LIST_ALL_VISIBLE}>
                <button
                  type="button"
                  class="tsc-fold"
                  aria-expanded={expanded() ? "true" : "false"}
                  aria-controls={listId}
                  onClick={() => setExpanded((value) => !value)}
                >
                  <Icon name={expanded() ? "chevron-up" : "chevron-down"} size="sm" />
                  {expanded()
                    ? t("taskStatus.fold.showLess")
                    : t("taskStatus.fold.showMore", {
                        count: rows().length - TASK_LIST_FOLD_VISIBLE,
                      })}
                </button>
              </Show>
              <Show when={footer()}>
                <button type="button" class="tsc-footer" onClick={() => void openAll()}>
                  <span>
                    {sameGroupLabel() !== ""
                      ? t("taskStatus.footer.viewGroupBoard", {
                          group: sameGroupLabel(),
                        })
                      : t("taskStatus.footer.viewAllTasks")}
                  </span>
                  <Icon name="arrow-up-right" size="sm" />
                </button>
              </Show>
              <Show when={notice()}>
                {(said) => (
                  <p class="task-status-card__notice" role="status">
                    {said()}
                  </p>
                )}
              </Show>
            </article>
          </Show>
        )}
      </Show>
    </Show>
  );
}
