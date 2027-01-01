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
import { t } from "@/shared/i18n";
import {
  classifyWidgetLink,
  type EntityLinkTarget,
  type WidgetLinkTarget,
} from "@/shared/lib/domain";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import { useEntityRefResolver } from "@/shared/ui/Markdown";
import {
  deriveTaskStatusPresentation,
  detailCompletedVisibleCount,
  parseTaskDetailCardInput,
  TASK_DETAIL_ALL_VISIBLE,
  TASK_DETAIL_FOLD_VISIBLE,
  type TaskDetailCardInput,
  type TaskDetailLink,
  taskStatusWord,
} from "../model/taskStatusCard";
import { TaskStatusIcon } from "./TaskRefCard";
import "./TaskStatusCard.css";

export interface TaskDetailCardProps {
  card: Card;
  hydration?: TaskStatusEntryHydration | null;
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
  bullet?: boolean;
  failure?: boolean;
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
    const base = props.failure ? "task-status-card__failure" : "task-status-card__fact";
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
  const completedListId = createUniqueId();

  createEffect(
    () => parsed()?.task,
    () => {
      setCompletedExpanded(false);
    },
  );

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

  return (
    <Show when={parsed()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(input) => (
        <Show when={entry()}>
          {(current) => {
            const shownEntry = () => current();
            const state = () => derived()!;
            const completed = () => input().completed;
            const visibleCompleted = () =>
              completed().slice(
                0,
                detailCompletedVisibleCount(completed().length, completedExpanded()),
              );
            const nextSteps = () => {
              const current = effectiveState();
              if (current === "completed" || current === "failed" || current === "canceled") {
                return [];
              }
              return current === "blocked"
                ? input().next_steps.filter((step) => step.owner === "user")
                : input().next_steps;
            };
            const failureReason = () => {
              if (effectiveState() !== "failed") return null;
              return input().failure?.reason.trim() || shownEntry().state_reason?.trim() || null;
            };
            const ownerLabel = (owner: "user" | "bot" | "external") =>
              owner === "user"
                ? t("taskStatus.owner.user")
                : owner === "bot"
                  ? t("taskStatus.owner.bot")
                  : t("taskStatus.owner.external");
            return (
              <article class="task-status-card task-status-card--detail">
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
                    {taskStatusWord(state())}
                  </h2>
                </header>
                <Show when={failureReason()}>
                  {(reason) => (
                    <EvidenceFact text={reason()} link={input().failure?.link} failure />
                  )}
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
                        class="tsc-fold"
                        aria-expanded={completedExpanded() ? "true" : "false"}
                        aria-controls={completedListId}
                        onClick={() => setCompletedExpanded((value) => !value)}
                      >
                        <Icon
                          name={completedExpanded() ? "chevron-up" : "chevron-down"}
                          size="sm"
                        />
                        {completedExpanded()
                          ? t("taskStatus.fold.showLess")
                          : t("taskStatus.fold.showMore", {
                              count: completed().length - TASK_DETAIL_FOLD_VISIBLE,
                            })}
                      </button>
                    </Show>
                  </section>
                </Show>
                <Show when={nextSteps().length > 0}>
                  <Show when={completed().length > 0}>
                    <hr class="tsc-divider" />
                  </Show>
                  <section class="task-status-card__section">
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
              </article>
            );
          }}
        </Show>
      )}
    </Show>
  );
}
