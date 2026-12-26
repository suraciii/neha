import { createEffect, createMemo, createSignal, createUniqueId, onCleanup, Show } from "solid-js";
import type { Card, TaskState } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import { type TaskRefCardReference, taskRefCardReference } from "./taskRefCardReference";
import "./TaskRefCard.css";

export interface TaskRefCardProps {
  card: Card;
  // Optional live lookups so a 1:1 Chat Card reflects the Task's current state,
  // readable title, and Group name once known, falling back to the snapshot.
  liveState?: (reference: TaskRefCardReference) => TaskState | null | undefined;
  liveTitle?: (reference: TaskRefCardReference) => string | null | undefined;
  groupName?: (groupId: string) => string | null | undefined;
  onOpen?: (reference: TaskRefCardReference) => Promise<string | null> | string | null;
}

// A compact clickable Task anchor inside a 1:1 Bot Chat (or Thread): names the
// Task, its current lifecycle pill, and its Group, and opens the Task's own
// Thread directly.
export default function TaskRefCard(props: TaskRefCardProps) {
  const reference = createMemo(() => taskRefCardReference(props.card));
  const [notice, setNotice] = createSignal<string | null>(null);
  const [opening, setOpening] = createSignal(false);
  const titleId = createUniqueId();
  let generation = 0;
  let disposed = false;

  createEffect(
    () => reference()?.task,
    () => {
      generation += 1;
      setNotice(null);
      setOpening(false);
    },
  );
  onCleanup(() => {
    disposed = true;
    generation += 1;
  });

  async function open(ref: TaskRefCardReference): Promise<void> {
    if (opening() || !props.onOpen) return;
    const current = ++generation;
    setOpening(true);
    setNotice(null);
    try {
      const said = await Promise.resolve(props.onOpen(ref));
      if (disposed || current !== generation) return;
      if (typeof said === "string" && said !== "") setNotice(said);
    } catch {
      if (disposed || current !== generation) return;
      setNotice(t("action.targetUnavailable"));
    } finally {
      if (!disposed && current === generation) setOpening(false);
    }
  }

  return (
    <Show when={reference()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(parsed) => {
        const state = () => props.liveState?.(parsed()) ?? parsed().state;
        const displayTitle = () => props.liveTitle?.(parsed())?.trim() || parsed().title;
        const badgeTone = () =>
          state() === "failed" || state() === "blocked"
            ? ("danger" as const)
            : state() === "completed"
              ? ("success" as const)
              : undefined;
        const containerName = () => props.groupName?.(parsed().group) ?? null;
        return (
          <article
            class="task-ref-card"
            data-task-ref={parsed().task}
            data-task-state={state()}
            tabindex={-1}
          >
            <div class="task-ref-card__row">
              <Icon name="kanban" size="sm" class="task-ref-card__icon" />
              <div class="task-ref-card__body">
                <div class="task-ref-card__title" id={titleId}>
                  {displayTitle()}
                </div>
                <div class="task-ref-card__meta">
                  <Badge
                    tone={badgeTone()}
                    class={`task-ref-card__state task-ref-card__state--${state()}`}
                  >
                    {t(`task.state.${state()}` as MessageKey)}
                  </Badge>
                  <Show when={containerName()}>
                    {(name) => <span class="task-ref-card__group">{name()}</span>}
                  </Show>
                </div>
              </div>
              <Show when={props.onOpen}>
                <Button
                  variant="quiet"
                  size="sm"
                  iconEnd="arrow-right"
                  loading={opening()}
                  disabled={opening()}
                  ariaDescribedBy={titleId}
                  onClick={() => void open(parsed())}
                >
                  {t("task.ref.open")}
                </Button>
              </Show>
            </div>
            <Show when={notice()}>
              {(said) => (
                <p class="task-ref-card__notice" role="status">
                  {said()}
                </p>
              )}
            </Show>
          </article>
        );
      }}
    </Show>
  );
}
