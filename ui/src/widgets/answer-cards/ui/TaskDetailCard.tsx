import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import type { Card, ResolvedEntity, TaskState, TaskStatusEntryHydration } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import {
  classifyWidgetLink,
  type EntityLinkTarget,
  type WidgetLinkTarget,
} from "@/shared/lib/domain";
import { timeOfDay } from "@/shared/lib/format";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import { useEntityRefResolver } from "@/shared/ui/Markdown";
import {
  deriveTaskStatusPresentation,
  detailCompletedVisibleCount,
  parseTaskDetailCardInput,
  TASK_DETAIL_ALL_VISIBLE,
  type TaskDetailCardInput,
  type TaskDetailLink,
  taskCompletedTimeLabel,
  taskStatusWord,
} from "../model/taskStatusCard";
import { TaskStatusIcon } from "./TaskRefCard";
import type { TaskRefCardReference } from "./taskRefCardReference";
import "./TaskStatusCard.css";

export interface TaskDetailCardProps {
  card: Card;
  hydration?: TaskStatusEntryHydration | null;
  // Mirrors TaskStatusHydration.hidden for the fail-closed cross-thread hide.
  hidden?: boolean;
  // True only when the rendering conversation is the Task's own Group/Board
  // Thread; 1:1 Chats always render cross-thread.
  inSameThread?: boolean;
  onOpen?: (reference: TaskRefCardReference) => Promise<string | null> | string | null;
}

function fallbackDetailEntry(input: TaskDetailCardInput): TaskStatusEntryHydration {
  return {
    kind: "task",
    task: input.task,
    group: input.group,
    thread: input.thread,
    title: input.completed[0]?.text ?? t("taskStatus.aria.taskFallback"),
    group_name: "",
    group_bot_count: 0,
    state: input.state,
    activity: "idle",
  };
}

function EvidenceFact(props: {
  text: string;
  link?: TaskDetailLink;
  owner?: string;
  lead?: string;
  bullet?: boolean;
  failure?: boolean;
  plain?: boolean;
}) {
  const resolver = useEntityRefResolver();
  const [entity, setEntity] = createSignal<ResolvedEntity | null | undefined>(undefined);
  const target = createMemo<WidgetLinkTarget | null>(() =>
    props.link ? classifyWidgetLink(props.link.url) : null,
  );
  const externalUrl = () => {
    const value = target();
    return value?.kind === "external" ? value.url : null;
  };
  const entityTarget = (): EntityLinkTarget | null => {
    const value = target();
    return value?.kind === "entity" ? value.target : null;
  };
  const clickableEntity = () =>
    entityTarget() !== null &&
    resolver !== null &&
    entity() !== undefined &&
    entity() !== null &&
    entity()?.navigable !== false;

  createEffect(
    () => entityTarget(),
    (next) => {
      const active = resolver;
      setEntity(undefined);
      if (!next || !active) {
        setEntity(null);
        return;
      }
      const status = active.lookup(next.id, next.kind);
      if (status.status === "resolved") {
        setEntity(status.entity);
        return;
      }
      if (status.status === "missing" || !active.resolve) {
        setEntity(null);
        return;
      }
      let cancelled = false;
      onCleanup(() => {
        cancelled = true;
      });
      void active
        .resolve(next.id, next.kind)
        .then((resolved) => {
          if (!cancelled) setEntity(resolved);
        })
        .catch(() => {
          if (!cancelled) setEntity(null);
        });
    },
  );

  async function openEntity(): Promise<void> {
    const next = entityTarget();
    const active = resolver;
    if (!next || !active) return;
    let resolved = entity();
    if (resolved === undefined || resolved === null) {
      if (!active.resolve) return;
      try {
        resolved = await active.resolve(next.id, next.kind);
      } catch {
        resolved = null;
      }
      setEntity(resolved);
    }
    if (resolved && resolved.navigable !== false) active.open(resolved);
  }

  const rowClass = () => {
    const base = props.failure
      ? "task-status-card__failure"
      : props.plain
        ? "task-status-card__fact tsc-fact--plain"
        : "task-status-card__fact";
    if (externalUrl() !== null) return `${base} tsc-link`;
    if (clickableEntity()) return `${base} tsc-link`;
    return base;
  };
  const evidenceClass = () => {
    if (externalUrl() !== null) return "tsc-evidence";
    if (clickableEntity()) return "tsc-evidence";
    return "tsc-evidence tsc-evidence--plain";
  };
  const content = () => (
    <>
      <Show when={props.bullet !== false && !props.failure}>
        <span class="task-status-card__bullet" aria-hidden="true">
          ·
        </span>
      </Show>
      <span class="task-status-card__fact-text">
        <Show when={props.lead}>{(lead) => <span class="tsc-next-step-lead">{lead()}</span>}</Show>
        <Show when={props.owner}>
          {(owner) => <span class="task-status-card__owner">{owner()} · </span>}
        </Show>
        {props.text}
      </span>
      <Show when={props.link}>
        {(link) => (
          <span class={evidenceClass()}>
            {link().label}
            <Show when={externalUrl() !== null || clickableEntity()}>
              <Icon name="arrow-up-right" size="xs" />
            </Show>
          </span>
        )}
      </Show>
    </>
  );

  return (
    <Show
      when={externalUrl() !== null}
      fallback={
        <Show when={clickableEntity()} fallback={<div class={rowClass()}>{content()}</div>}>
          <button type="button" class={rowClass()} onClick={() => void openEntity()}>
            {content()}
          </button>
        </Show>
      }
    >
      <a
        class={rowClass()}
        href={externalUrl() ?? undefined}
        target="_blank"
        rel="noopener noreferrer"
      >
        {content()}
      </a>
    </Show>
  );
}

// The bound-Task layout of the shared Task Status Card shell: one current
// status, evidence links, and the nearest next step.
export default function TaskDetailCard(props: TaskDetailCardProps) {
  const parsed = createMemo(() => parseTaskDetailCardInput(props.card));
  const [completedExpanded, setCompletedExpanded] = createSignal(false);
  const [opening, setOpening] = createSignal(false);
  const [notice, setNotice] = createSignal<string | null>(null);
  const completedListId = createUniqueId();
  let disposed = false;
  onCleanup(() => {
    disposed = true;
  });

  createEffect(
    () => parsed()?.task,
    () => {
      setCompletedExpanded(false);
      setNotice(null);
    },
  );

  const crossThread = () => props.inSameThread !== true;
  const hidden = () => crossThread() && props.hidden === true;

  const entry = createMemo<TaskStatusEntryHydration | null>(() => {
    const input = parsed();
    if (!input) return null;
    const hydrated = props.hydration;
    if (hydrated && hydrated.kind === "task" && hydrated.task === input.task) return hydrated;
    return fallbackDetailEntry(input);
  });
  const derived = createMemo(() => {
    const current = entry();
    return current ? deriveTaskStatusPresentation(current, "detail") : null;
  });
  const effectiveState = (): TaskState | null => {
    const input = parsed();
    if (!input) return null;
    return entry()?.state ?? input.state;
  };

  async function openThread(): Promise<void> {
    const input = parsed();
    const currentEntry = entry();
    if (!input || opening() || !props.onOpen) return;
    setOpening(true);
    setNotice(null);
    try {
      const reference: TaskRefCardReference = {
        task: input.task,
        group: input.group,
        thread: input.thread,
        title:
          currentEntry?.title.trim() ||
          input.completed[0]?.text ||
          t("taskStatus.aria.taskFallback"),
        state: currentEntry?.state ?? input.state,
      };
      const said = await Promise.resolve(props.onOpen(reference));
      if (disposed) return;
      if (typeof said === "string" && said !== "") setNotice(said);
    } catch {
      if (disposed) return;
      setNotice(t("taskStatus.unavailable"));
    } finally {
      if (!disposed) setOpening(false);
    }
  }

  return (
    <Show when={!hidden()}>
      <Show when={parsed()} fallback={<CardPlaceholder kind={props.card.kind} />}>
        {(input) => (
          <Show when={entry()}>
            {(current) => {
              const shownEntry = () => current();
              const state = () => derived()!;
              const displayTitle = () =>
                shownEntry().title.trim() ||
                input().completed[0]?.text ||
                t("taskStatus.aria.taskFallback");
              const groupName = () => shownEntry().group_name.trim();
              const completed = () => input().completed;
              const visibleCompleted = () =>
                completed().slice(
                  0,
                  detailCompletedVisibleCount(completed().length, completedExpanded()),
                );
              const foldedCompleted = () =>
                completed().length - detailCompletedVisibleCount(completed().length, false);
              const failedState = () => effectiveState() === "failed";
              const nextSteps = () => {
                const current = effectiveState();
                if (current === "failed" || current === "completed" || current === "canceled") {
                  return [];
                }
                return current === "blocked"
                  ? input().next_steps.filter((step) => step.owner === "user")
                  : input().next_steps;
              };
              const failedNextSteps = () => (failedState() ? input().next_steps : []);
              const failureReason = () => {
                if (!failedState()) return null;
                return input().failure?.reason.trim() || shownEntry().state_reason?.trim() || null;
              };
              const attemptTime = () => {
                if (!failedState()) return "";
                const at = shownEntry().last_activity;
                return at ? timeOfDay(at) : "";
              };
              const completedAt = () => {
                if (effectiveState() !== "completed") return "";
                return taskCompletedTimeLabel(shownEntry().last_activity);
              };
              const ownerLabel = (owner: "user" | "bot" | "external") =>
                owner === "user"
                  ? t("taskStatus.owner.user")
                  : owner === "bot"
                    ? t("taskStatus.owner.bot")
                    : t("taskStatus.owner.external");
              const failedOwnerLabel = (owner: "user" | "bot" | "external") =>
                owner === "user"
                  ? t("taskStatus.detail.you")
                  : owner === "bot"
                    ? t("taskStatus.owner.bot")
                    : t("taskStatus.owner.external");
              const nextStepLead = (owner: "user" | "bot" | "external") => {
                const separator = locale() === "zh-CN" ? "：" : ": ";
                return `${t("taskStatus.detail.nextSteps")} · ${failedOwnerLabel(owner)}${separator}`;
              };
              return (
                <article class="task-status-card task-status-card--detail">
                  <Show when={crossThread()}>
                    <div class="tsc-locator">
                      <span class="tsc-locator-title">{displayTitle()}</span>
                      <Show when={groupName() !== ""}>
                        <span class="tsc-locator-place">{groupName()}</span>
                      </Show>
                      <Show when={props.onOpen}>
                        <button
                          type="button"
                          class="tsc-locator-open"
                          aria-label={
                            groupName() !== ""
                              ? t("taskStatus.detail.openThreadAria", {
                                  title: displayTitle(),
                                  group: groupName(),
                                })
                              : t("taskStatus.aria.openThread", { title: displayTitle() })
                          }
                          aria-busy={opening() ? "true" : "false"}
                          onClick={() => void openThread()}
                        >
                          {t("taskStatus.detail.openThread")}
                          <Icon name="chevron-right" size="sm" />
                        </button>
                      </Show>
                    </div>
                  </Show>
                  <header class="task-status-card__head">
                    <TaskStatusIcon
                      icon={state().icon}
                      size="md"
                      class={
                        state().icon === "hash"
                          ? "tsc-glyph"
                          : `task-status-card__icon task-status-card__icon--${state().tone}`
                      }
                    />
                    <h2
                      class={`task-status-card__status task-status-card__status--${state().tone}`}
                      aria-live="polite"
                      data-task-status={state().stateKey}
                    >
                      <span>{taskStatusWord(state())}</span>
                      <Show when={completedAt()}>
                        {(label) => (
                          <time class="tsc-completed-at" datetime={shownEntry().last_activity}>
                            · {label()}
                          </time>
                        )}
                      </Show>
                    </h2>
                  </header>
                  <Show when={failedState()}>
                    <div class="tsc-problem">
                      <Show when={failureReason()}>
                        {(reason) => (
                          <EvidenceFact text={reason()} link={input().failure?.link} failure />
                        )}
                      </Show>
                      <Show when={attemptTime() !== ""}>
                        <p class="tsc-attempt">
                          {t("taskStatus.detail.lastAttempt", { time: attemptTime() })}
                        </p>
                      </Show>
                      <Show when={failedNextSteps().length > 0}>
                        <section class="task-status-card__section tsc-failed-next">
                          <For each={failedNextSteps()}>
                            {(step) => (
                              <EvidenceFact
                                text={step.text}
                                link={step.link}
                                lead={nextStepLead(step.owner)}
                                bullet={false}
                                plain
                              />
                            )}
                          </For>
                        </section>
                      </Show>
                    </div>
                  </Show>
                  <Show when={completed().length > 0}>
                    <section class="task-status-card__section">
                      <Show when={effectiveState() !== "completed"}>
                        <h3 class="task-status-card__section-label">
                          {t("taskStatus.detail.completed")}
                        </h3>
                      </Show>
                      <ul id={completedListId} class="task-status-card__facts">
                        <For each={visibleCompleted()}>
                          {(item) => (
                            <li>
                              <EvidenceFact text={item.text} link={item.link} />
                            </li>
                          )}
                        </For>
                      </ul>
                      <Show when={completed().length > TASK_DETAIL_ALL_VISIBLE}>
                        <button
                          type="button"
                          class="tsc-fold tsc-detail-fold"
                          aria-expanded={completedExpanded() ? "true" : "false"}
                          aria-controls={completedListId}
                          onClick={() => setCompletedExpanded((value) => !value)}
                        >
                          <span>
                            {completedExpanded()
                              ? t("taskStatus.fold.showLess")
                              : t("taskStatus.fold.showMore", {
                                  count: foldedCompleted(),
                                })}
                          </span>
                          <Icon
                            name={completedExpanded() ? "chevron-up" : "chevron-down"}
                            size="sm"
                          />
                        </button>
                      </Show>
                    </section>
                  </Show>
                  <Show when={nextSteps().length > 0}>
                    <section class="task-status-card__section tsc-next-section">
                      <h3 class="task-status-card__section-label">
                        {t("taskStatus.detail.nextSteps")}
                      </h3>
                      <ul class="task-status-card__facts">
                        <For each={nextSteps()}>
                          {(step) => (
                            <li>
                              <EvidenceFact
                                text={step.text}
                                link={step.link}
                                owner={ownerLabel(step.owner)}
                              />
                            </li>
                          )}
                        </For>
                      </ul>
                    </section>
                  </Show>
                  <Show when={notice()}>
                    {(said) => (
                      <p class="task-status-card__notice" role="status">
                        {said()}
                      </p>
                    )}
                  </Show>
                </article>
              );
            }}
          </Show>
        )}
      </Show>
    </Show>
  );
}
