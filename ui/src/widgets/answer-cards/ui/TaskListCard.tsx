import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import type {
  Card,
  TaskStatusEntryHydration,
  TaskStatusHydration,
  WorkPlanSummary,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  isTerminalTaskState,
  type WorkProgressState,
  workProgressEntryVisible,
  workProgressStateOf,
} from "@/shared/lib/chat";
import { timeOfDay } from "@/shared/lib/format";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon, { type IconName } from "@/shared/ui/Icon";
import { WorkProgressInline } from "@/shared/ui/WorkProgress";
import {
  activeWaitPointer,
  deriveTaskStatusPresentation,
  fallbackListItemEntry,
  listVisibleCount,
  parseTaskListCardInput,
  projectTaskSummary,
  resolveTaskStatusRowReason,
  shouldShowArchivedTag,
  shouldShowAssignee,
  shouldShowListFooter,
  sortTaskStatusListItems,
  TASK_LIST_ALL_VISIBLE,
  TASK_LIST_FOLD_VISIBLE,
  TASK_SUMMARY_BUCKET_ORDER,
  type TaskListCardInput,
  type TaskListCardItem,
  type TaskSummaryBucket,
  taskCompletedTimeLabel,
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
  workPlanOf?: (group: string, thread: string, task?: string) => WorkPlanSummary | null;
  // The parent Message's own time, used by the summary scope line.
  messageAt?: string;
  // Whether a wait pointer can be answered in place in this Chat (1:1 only).
  canOpenWaitInPlace?: (wait: TaskOpenWaitFocus) => boolean;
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

function rowProgressState(entry: TaskStatusEntryHydration): WorkProgressState {
  return workProgressStateOf({
    surface: "task",
    taskState: entry.state ?? null,
    archived: entry.archived === true,
    chatStatus:
      entry.activity === "waiting"
        ? "waiting"
        : entry.activity === "failed"
          ? "failed"
          : entry.activity === "running"
            ? "working"
            : undefined,
    activeRun: entry.activity === "running",
    waitingOn: entry.waiting_on_count ?? 0,
  });
}

function rowProgressSummary(
  workPlanOf: TaskListCardProps["workPlanOf"],
  row: ListRow,
): WorkPlanSummary | null {
  if (workPlanOf !== undefined) {
    return workPlanOf(
      row.entry.group || row.item.group,
      row.entry.thread || row.item.thread,
      row.entry.task ?? row.item.task,
    );
  }
  return (
    (row.entry as TaskStatusEntryHydration & { work_plan_summary?: WorkPlanSummary })
      .work_plan_summary ?? null
  );
}

function rowProgressVisible(workPlanOf: TaskListCardProps["workPlanOf"], row: ListRow): boolean {
  const summary = rowProgressSummary(workPlanOf, row);
  return (
    summary !== null &&
    workProgressEntryVisible({
      summary,
      state: rowProgressState(row.entry),
      terminal: row.entry.archived === true || isTerminalTaskState(row.entry.state),
      waitingOn: row.entry.waiting_on_count ?? 0,
    })
  );
}

function summaryBucketLabel(bucket: TaskSummaryBucket): string {
  switch (bucket) {
    case "needs_you":
      return t("taskStatus.state.needsYou");
    case "failed":
      return t("taskStatus.state.failed");
    case "in_progress":
      return t("taskStatus.state.inProgress");
    case "backlog":
      return t("boards.lane.todo");
    case "completed":
      return t("taskStatus.state.completed");
  }
}

const SUMMARY_BUCKET_ICONS: Record<TaskSummaryBucket, IconName> = {
  needs_you: "dot",
  failed: "alert",
  in_progress: "play",
  backlog: "clock",
  completed: "check",
};

function TaskSummaryRow(props: {
  row: ListRow;
  workPlanOf?: TaskListCardProps["workPlanOf"];
  openingKey: string | null;
  multiGroup: boolean;
  sameGroupAssigneeIds: readonly string[];
  canOpenWaitInPlace?: (wait: TaskOpenWaitFocus) => boolean;
  openRow: (row: ListRow) => void;
}) {
  const uid = createUniqueId();
  const derived = createMemo(() => deriveTaskStatusPresentation(props.row.entry, "list"));
  const stateTone = () => {
    const key = derived().stateKey;
    if (key === "taskStatus.state.failed") return "danger";
    if (key === "taskStatus.state.completed") return "success";
    return "neutral";
  };
  const reason = () =>
    resolveTaskStatusRowReason(props.row.entry, {
      note: props.row.item.note,
      note_state: props.row.item.note_state,
      state: props.row.item.state,
    });
  const title = () => props.row.entry.title.trim() || props.row.item.title;
  const showAssignee = () =>
    shouldShowAssignee({
      layout: "list",
      entry: props.row.entry,
      groupBotCount: props.row.entry.group_bot_count,
      sameGroupAssigneeIds: props.sameGroupAssigneeIds,
    });
  const completedTime = () =>
    derived().stateKey === "taskStatus.state.completed"
      ? taskCompletedTimeLabel(props.row.entry.last_activity)
      : "";
  const wait = () => activeWaitPointer(props.row.entry);
  const respond = () => {
    const pointer = wait();
    return (
      derived().stateKey === "taskStatus.state.needsYou" &&
      pointer !== undefined &&
      props.canOpenWaitInPlace?.(pointer) === true
    );
  };
  const metaId = `${uid}-meta`;
  const reasonId = `${uid}-reason`;
  const trailId = `${uid}-trail`;
  const describedBy = () => `${metaId}${reason() ? ` ${reasonId}` : ""} ${trailId}`;
  return (
    <button
      type="button"
      class="tsc-sum-row"
      data-task-status={derived().stateKey}
      aria-label={t(
        props.row.item.kind === "task" ? "taskStatus.aria.openTask" : "taskStatus.aria.openThread",
        { title: title() },
      )}
      aria-busy={props.openingKey === entryKey(props.row.entry) ? "true" : "false"}
      aria-describedby={describedBy()}
      aria-haspopup={respond() ? "dialog" : undefined}
      onClick={() => props.openRow(props.row)}
    >
      <span class={`tsc-sum-marker tsc-sum-marker--${derived().tone}`} aria-hidden="true">
        <TaskStatusIcon
          icon={derived().icon}
          size="md"
          class={derived().icon === "hash" ? "tsc-glyph" : undefined}
        />
      </span>
      <span class="tsc-sum-copy">
        <span class="tsc-sum-title">{title()}</span>
        <span class="tsc-sum-meta" id={metaId}>
          <span class={`tsc-sum-state tsc-sum-state--${stateTone()}`}>
            {taskStatusWord(derived())}
          </span>
          <Show when={rowProgressVisible(props.workPlanOf, props.row)}>
            <WorkProgressInline
              summary={rowProgressSummary(props.workPlanOf, props.row)!}
              state={rowProgressState(props.row.entry)}
            />
          </Show>
          <Show when={completedTime()}>
            {(label) => (
              <time class="tsc-sum-time" datetime={props.row.entry.last_activity}>
                {label()}
              </time>
            )}
          </Show>
          <Show when={showAssignee() && props.row.entry.assignee_name}>
            {(name) => <span class="tsc-sum-owner">{name()}</span>}
          </Show>
          <Show when={props.multiGroup && props.row.entry.group_name.trim() !== ""}>
            <span class="tsc-sum-place">{props.row.entry.group_name}</span>
          </Show>
          <Show when={shouldShowArchivedTag(props.row.entry)}>
            <span class="tsc-sum-archived">{t("taskStatus.archived")}</span>
          </Show>
        </span>
        <Show when={reason()}>
          {(line) => (
            <span class="tsc-sum-reason" id={reasonId}>
              {line()}
            </span>
          )}
        </Show>
      </span>
      <span class={`tsc-sum-trail${respond() ? " tsc-sum-trail--respond" : ""}`} id={trailId}>
        <Show when={respond()}>{t("taskStatus.summary.review")}</Show>
        <Icon name="chevron-right" size="sm" />
      </span>
    </button>
  );
}

export default function TaskListCard(props: TaskListCardProps) {
  const parsed = createMemo(() => parseTaskListCardInput(props.card));
  const [expanded, setExpanded] = createSignal(false);
  const [summaryBucket, setSummaryBucket] = createSignal<TaskSummaryBucket | null>(null);
  const [summaryExpanded, setSummaryExpanded] = createSignal(false);
  const [opening, setOpening] = createSignal<string | null>(null);
  const [notice, setNotice] = createSignal<string | null>(null);
  const listId = createUniqueId();
  let disposed = false;
  let summaryStripEl: HTMLFieldSetElement | undefined;
  onCleanup(() => {
    disposed = true;
  });

  createEffect(
    () => parsed(),
    () => {
      setSummaryBucket(null);
      setSummaryExpanded(false);
    },
  );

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

  const summaryProjection = createMemo(() =>
    projectTaskSummary(rows(), {
      bucket: summaryBucket(),
      expanded: summaryExpanded(),
    }),
  );
  const summarySelected = () => summaryProjection().selected;
  createEffect(
    () => summaryBucket() !== null && summaryProjection().selected === null,
    (invalid) => {
      if (invalid) setSummaryBucket(null);
    },
  );
  const summaryNonZeroBuckets = createMemo(() =>
    TASK_SUMMARY_BUCKET_ORDER.filter((bucket) => summaryProjection().counts[bucket] > 0),
  );
  const summaryScope = () => {
    const all = rows();
    const groupCount = groups().size;
    const groupPart =
      groupCount === 1
        ? sameGroupLabel() || t("taskStatus.summary.groups", { count: 1 })
        : t("taskStatus.summary.groups", { count: groupCount });
    const sent = props.messageAt ? timeOfDay(props.messageAt) : "";
    return sent !== ""
      ? t("taskStatus.summary.scope", { scope: groupPart, count: all.length, time: sent })
      : t("taskStatus.summary.scopeLive", { scope: groupPart, count: all.length });
  };
  const summaryCalm = () =>
    props.hydration != null &&
    props.hydration.hidden !== true &&
    summaryProjection().counts.needs_you === 0 &&
    summaryProjection().counts.failed === 0;
  const summaryRange = createMemo(() => {
    const projection = summaryProjection();
    if (projection.selected !== null) {
      return t("taskStatus.summary.bucketRange", {
        bucket: summaryBucketLabel(projection.selected),
        count: projection.size,
      });
    }
    if (projection.more > 0) {
      return t("taskStatus.summary.overviewRange", {
        shown: projection.visible.length,
        total: projection.size,
      });
    }
    return "";
  });
  const summaryDraftsHint = createMemo(() => {
    const projection = summaryProjection();
    if (projection.selected === null && projection.drafts.length > 0 && !projection.showDrafts) {
      return t("taskStatus.summary.draftsHint", { count: projection.drafts.length });
    }
    return "";
  });
  const summaryAssigneeIds = createMemo(() => {
    const map = new Map<string, string[]>();
    for (const row of rows()) {
      if (isTerminalTaskState(row.entry.state)) continue;
      const id = row.entry.assignee_id;
      if (!id) continue;
      const known = map.get(row.entry.group) ?? [];
      if (!known.includes(id)) known.push(id);
      map.set(row.entry.group, known);
    }
    return map;
  });
  const summaryFooter = () => {
    const input = parsed();
    if (!input) return false;
    return shouldShowListFooter(input.total_count, rows().length);
  };

  function selectSummaryBucket(next: TaskSummaryBucket | null): void {
    const previous = summarySelected();
    setSummaryExpanded(false);
    setSummaryBucket(next);
    if (next === null && previous !== null) {
      queueMicrotask(() => {
        summaryStripEl?.querySelector<HTMLElement>(`[data-bucket="${previous}"]`)?.focus();
      });
    }
  }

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

  const summaryRow = (row: ListRow) => (
    <li class="tsc-sum-item">
      <TaskSummaryRow
        row={row}
        workPlanOf={props.workPlanOf}
        openingKey={opening()}
        multiGroup={groups().size > 1}
        sameGroupAssigneeIds={summaryAssigneeIds().get(row.entry.group) ?? []}
        canOpenWaitInPlace={props.canOpenWaitInPlace}
        openRow={(target) => void openRow(target)}
      />
    </li>
  );

  return (
    <Show when={props.hydration?.hidden !== true && !taskListCardHasEmptyItems(props.card)}>
      <Show when={parsed()} fallback={<CardPlaceholder kind={props.card.kind} />}>
        {(input) => (
          <Show when={rows().length > 0}>
            <Show
              when={input().summary_bar === true}
              fallback={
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
                                  !isTerminalTaskState(candidate.entry.state),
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
                                  <Show when={rowProgressVisible(props.workPlanOf, row)}>
                                    <WorkProgressInline
                                      summary={rowProgressSummary(props.workPlanOf, row)!}
                                      state={rowProgressState(row.entry)}
                                    />
                                  </Show>
                                  <Show when={showAssignee() && row.entry.assignee_name}>
                                    {(name) => <span class="task-status-card__meta">{name()}</span>}
                                  </Show>
                                  <Show
                                    when={groups().size > 1 && row.entry.group_name.trim() !== ""}
                                  >
                                    <span class="task-status-card__meta">
                                      {row.entry.group_name}
                                    </span>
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
                              <Icon
                                name="chevron-right"
                                size="sm"
                                class="task-status-card__chevron"
                              />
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
              }
            >
              <article class="task-status-card task-status-card--list task-status-card--summary">
                <header class="tsc-sum-head">
                  <h2 class="task-status-card__heading tsc-sum-heading">{input().title}</h2>
                  <p class="tsc-sum-scope">{summaryScope()}</p>
                  <Show when={summaryCalm()}>
                    <p class="tsc-sum-calm">{t("taskStatus.summary.calm")}</p>
                  </Show>
                </header>
                <Show when={summaryNonZeroBuckets().length > 0}>
                  <fieldset
                    class="tsc-sum-strip"
                    aria-label={t("taskStatus.summary.stripLabel")}
                    ref={summaryStripEl}
                  >
                    <Show when={summarySelected() !== null}>
                      <button
                        type="button"
                        class="tsc-sum-all"
                        aria-label={t("taskStatus.summary.allAria")}
                        aria-controls={listId}
                        onClick={() => selectSummaryBucket(null)}
                      >
                        <Icon name="chevron-left" size="sm" />
                        <span>{t("taskStatus.summary.all")}</span>
                      </button>
                    </Show>
                    <For each={summaryNonZeroBuckets()}>
                      {(bucket) => (
                        <button
                          type="button"
                          class="tsc-sum-bucket"
                          data-bucket={bucket}
                          aria-pressed={summarySelected() === bucket ? "true" : "false"}
                          aria-controls={listId}
                          aria-label={`${summaryBucketLabel(bucket)} ${
                            summaryProjection().counts[bucket]
                          }`}
                          onClick={() =>
                            selectSummaryBucket(summarySelected() === bucket ? null : bucket)
                          }
                        >
                          <Icon
                            name={SUMMARY_BUCKET_ICONS[bucket]}
                            size="sm"
                            class="tsc-sum-bucket-icon"
                          />
                          <span class="tsc-sum-count">
                            <Icon
                              name={SUMMARY_BUCKET_ICONS[bucket]}
                              size="sm"
                              class="tsc-sum-count-icon"
                            />
                            {summaryProjection().counts[bucket]}
                          </span>
                          <span class="tsc-sum-label">{summaryBucketLabel(bucket)}</span>
                        </button>
                      )}
                    </For>
                  </fieldset>
                </Show>
                <Show when={summaryRange() !== "" || summaryDraftsHint() !== ""}>
                  <p class="tsc-sum-range" role="status">
                    <Show when={summaryRange() !== ""}>
                      <span>{summaryRange()}</span>
                    </Show>
                    <Show when={summaryDraftsHint() !== ""}>
                      <span>{summaryDraftsHint()}</span>
                    </Show>
                  </p>
                </Show>
                <ul id={listId} class="tsc-sum-rows" aria-live="polite">
                  <For each={summaryProjection().visible}>{(row) => summaryRow(row)}</For>
                </ul>
                <Show when={summaryProjection().more > 0}>
                  <button
                    type="button"
                    class="tsc-sum-fold"
                    aria-expanded={summaryExpanded() ? "true" : "false"}
                    aria-controls={listId}
                    onClick={() => setSummaryExpanded((value) => !value)}
                  >
                    <span>
                      {summaryExpanded()
                        ? t("taskStatus.fold.showLess")
                        : t("taskStatus.fold.showMore", {
                            count: summaryProjection().more,
                          })}
                    </span>
                    <Icon name={summaryExpanded() ? "chevron-up" : "chevron-down"} size="sm" />
                  </button>
                </Show>
                <Show when={summaryProjection().visibleDrafts.length > 0}>
                  <section class="tsc-sum-drafts">
                    <div class="tsc-sum-draft-heading">{t("taskStatus.summary.draftsHeading")}</div>
                    <ul class="tsc-sum-rows">
                      <For each={summaryProjection().visibleDrafts}>{(row) => summaryRow(row)}</For>
                    </ul>
                  </section>
                </Show>
                <Show when={summaryFooter()}>
                  <button type="button" class="tsc-sum-exit" onClick={() => void openAll()}>
                    <span>
                      {t("taskStatus.summary.footerCount", {
                        shown: rows().length,
                        total: input().total_count ?? rows().length,
                      })}
                    </span>
                    <span class="tsc-sum-exit-link">
                      · {t("taskStatus.summary.viewAll")}
                      <Icon name="arrow-up-right" size="sm" />
                    </span>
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
          </Show>
        )}
      </Show>
    </Show>
  );
}
