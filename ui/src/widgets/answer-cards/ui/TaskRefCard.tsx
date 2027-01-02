import { createMemo, createSignal, onCleanup, Show } from "solid-js";
import type { Card, TaskStatusEntryHydration, WorkPlanSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  isTerminalTaskState,
  type WorkProgressState,
  workProgressEntryVisible,
  workProgressStateOf,
} from "@/shared/lib/chat";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import { WorkProgressInline } from "@/shared/ui/WorkProgress";
import {
  activeWaitPointer,
  deriveTaskStatusPresentation,
  fallbackTaskRefEntry,
  resolveTaskStatusRowReason,
  shouldShowArchivedTag,
  shouldShowAssignee,
  type TaskStatusIconName,
  taskStatusWord,
} from "../model/taskStatusCard";
import { type TaskRefCardReference, taskRefCardReference } from "./taskRefCardReference";
import "./TaskStatusCard.css";

export interface TaskOpenWaitFocus {
  id: string;
  kind: "approval" | "credential" | "question" | "control";
}

export interface TaskRefCardProps {
  card: Card;
  hydration?: TaskStatusEntryHydration | null;
  workPlanOf?: (group: string, thread: string, task?: string) => WorkPlanSummary | null;
  currentChatBotId?: string | null;
  inSameGroup?: boolean;
  groupName?: string;
  onOpen?: (
    reference: TaskRefCardReference,
    waitFocus?: TaskOpenWaitFocus,
  ) => Promise<string | null> | string | null;
}

export function TaskStatusIcon(props: {
  icon: TaskStatusIconName;
  size?: "sm" | "md";
  class?: string;
}) {
  return (
    <Show
      when={props.icon !== "hash"}
      fallback={
        <span class={props.class ?? "tsc-glyph"} aria-hidden="true">
          #
        </span>
      }
    >
      <Icon
        name={props.icon as Exclude<TaskStatusIconName, "hash">}
        size={props.size ?? "sm"}
        class={props.class}
      />
    </Show>
  );
}

// The single-Task layout of the shared Task Status Card shell: one whole-card
// button that opens the target Thread (and focuses its pending wait card).
export default function TaskRefCard(props: TaskRefCardProps) {
  const reference = createMemo(() => taskRefCardReference(props.card));
  const [notice, setNotice] = createSignal<string | null>(null);
  const [opening, setOpening] = createSignal(false);
  let generation = 0;
  let disposed = false;
  onCleanup(() => {
    disposed = true;
    generation += 1;
  });

  const entry = createMemo<TaskStatusEntryHydration | null>(() => {
    const ref = reference();
    if (!ref) return null;
    const hydrated = props.hydration;
    if (hydrated && hydrated.kind === "task" && hydrated.task === ref.task) return hydrated;
    return fallbackTaskRefEntry(ref);
  });
  const derived = createMemo(() => {
    const current = entry();
    return current ? deriveTaskStatusPresentation(current, "compact") : null;
  });
  const progressSummary = () => {
    const ref = reference();
    const current = entry();
    if (!ref || !current) return null;
    return (
      props.workPlanOf?.(current.group || ref.group, current.thread || ref.thread, ref.task) ?? null
    );
  };
  const progressState = (): WorkProgressState => {
    const current = entry();
    if (!current) return "idle";
    return workProgressStateOf({
      surface: "task",
      taskState: current.state ?? null,
      archived: current.archived === true,
      chatStatus:
        current.activity === "waiting"
          ? "waiting"
          : current.activity === "failed"
            ? "failed"
            : current.activity === "running"
              ? "working"
              : undefined,
      activeRun: current.activity === "running",
      waitingOn: current.waiting_on_count ?? 0,
    });
  };
  const progressVisible = () => {
    const summary = progressSummary();
    const current = entry();
    if (!summary || !current) return false;
    return workProgressEntryVisible({
      summary,
      state: progressState(),
      terminal: current.archived === true || isTerminalTaskState(current.state),
      waitingOn: current.waiting_on_count ?? 0,
    });
  };

  async function open(): Promise<void> {
    const ref = reference();
    const currentEntry = entry();
    if (!ref || opening() || !props.onOpen) return;
    const current = ++generation;
    setOpening(true);
    setNotice(null);
    try {
      const liveReference = {
        ...ref,
        title: currentEntry?.title.trim() || ref.title,
        state: currentEntry?.state ?? ref.state,
      };
      const said = await Promise.resolve(
        props.onOpen(liveReference, activeWaitPointer(currentEntry ?? undefined)),
      );
      if (disposed || current !== generation) return;
      if (typeof said === "string" && said !== "") setNotice(said);
    } catch {
      if (disposed || current !== generation) return;
      setNotice(t("taskStatus.unavailable"));
    } finally {
      if (!disposed && current === generation) setOpening(false);
    }
  }

  return (
    <Show when={reference()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(parsed) => (
        <Show when={entry()}>
          {(current) => {
            const shownEntry = () => current();
            const state = () => derived()!;
            const displayTitle = () =>
              shownEntry().title.trim() ||
              parsed().title.trim() ||
              t("taskStatus.aria.taskFallback");
            const showAssignee = () =>
              shouldShowAssignee({
                layout: "compact",
                entry: shownEntry(),
                currentChatBotId: props.currentChatBotId,
                groupBotCount: shownEntry().group_bot_count,
              });
            const showGroup = () =>
              props.inSameGroup !== true &&
              (shownEntry().group_name.trim() !== "" || (props.groupName?.trim() ?? "") !== "");
            const reason = () => resolveTaskStatusRowReason(shownEntry());
            return (
              <button
                type="button"
                class="task-status-card task-status-card--compact tsc-compact"
                data-task-ref={parsed().task}
                data-task-state={shownEntry().state ?? parsed().state}
                data-task-status={state().stateKey}
                aria-label={t("taskStatus.aria.openTask", { title: displayTitle() })}
                aria-busy={opening() ? "true" : "false"}
                onClick={() => void open()}
              >
                <TaskStatusIcon
                  icon={state().icon}
                  class={
                    state().icon === "hash"
                      ? "tsc-glyph"
                      : `task-status-card__icon task-status-card__icon--${state().tone}`
                  }
                />
                <span class="task-status-card__body">
                  <span class="task-status-card__title task-status-card__title--compact">
                    {displayTitle()}
                  </span>
                  <span class="task-status-card__state-line">
                    <span
                      class={`task-status-card__state task-status-card__state--${state().tone}`}
                    >
                      {taskStatusWord(state())}
                    </span>
                    <Show when={progressVisible() && progressSummary()}>
                      {(summary) => (
                        <WorkProgressInline summary={summary()} state={progressState()} />
                      )}
                    </Show>
                    <Show when={showAssignee() && shownEntry().assignee_name}>
                      {(name) => <span class="task-status-card__meta">{name()}</span>}
                    </Show>
                    <Show when={showGroup()}>
                      <span class="task-status-card__meta">
                        {shownEntry().group_name.trim() || props.groupName?.trim()}
                      </span>
                    </Show>
                    <Show when={shouldShowArchivedTag(shownEntry())}>
                      <span class="task-status-card__meta">· {t("taskStatus.archived")}</span>
                    </Show>
                  </span>
                  <Show when={reason()}>
                    {(line) => <span class="task-status-card__reason">{line()}</span>}
                  </Show>
                  <Show when={notice()}>
                    {(said) => (
                      <span class="task-status-card__notice" role="status">
                        {said()}
                      </span>
                    )}
                  </Show>
                </span>
                <Show when={props.onOpen}>
                  <Icon name="chevron-right" size="sm" class="task-status-card__chevron" />
                </Show>
              </button>
            );
          }}
        </Show>
      )}
    </Show>
  );
}
