import { createSignal, For, Show } from "solid-js";
import type { Account, Bot, Commands, Group, TaskView, User } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computerIdentity";
import { canManageTask, taskTitle } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import "./TaskCard.css";

interface TaskCardProps {
  task: TaskView;
  group: Group;
  account: Account;
  users: User[];
  bots: Bot[];
  tasks: TaskView[];
  titles?: Record<string, string>;
  commands: Commands;
  onEdit: (task: TaskView) => void;
  onChanged: () => void;
  onOpen?: (task: TaskView) => void;
}

// The Task Card on a Group Thread root. Authority comes from the Group and the
// Task owner; a reader without it sees the same facts and no mutation control.
export default function TaskCard(props: TaskCardProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  // Cancelling is not reversible, so the card asks twice before it writes.
  const [armedCancel, setArmedCancel] = createSignal(false);
  const manageable = () => canManageTask(props.group, props.account, props.task);
  const cancellable = () =>
    manageable() && !["completed", "failed", "canceled"].includes(props.task.state);
  const reopenable = () =>
    props.task.owner === props.account.id && props.task.state === "completed";
  const userName = (id: string) => props.users.find((user) => user.id === id)?.display_name ?? id;
  // The card reads no Computers, so same-named Bots are told apart by ID tail.
  const botName = (id: string) => {
    const known = props.bots.find((bot) => bot.id === id);
    return known ? botDisplayName(known, props.bots, []) : id;
  };
  const title = () => taskTitle(props.task, props.titles);
  const needTitle = (id: string) => {
    const need = props.tasks.find((task) => task.task === id);
    return need ? taskTitle(need, props.titles) : id;
  };

  async function change(command: "task_cancel" | "task_reopen"): Promise<boolean> {
    if (busy()) return false;
    setBusy(true);
    setError(null);
    try {
      await props.commands.command(command, { task: props.task.task });
      props.onChanged();
      return true;
    } catch (reason) {
      setError(messageFor(reason));
      return false;
    } finally {
      setBusy(false);
    }
  }

  return (
    <article class="task-card" data-task={props.task.task}>
      <header class="task-card__head">
        <span class={`task-card__state task-card__state--${props.task.state} badge`}>
          {t(`task.state.${props.task.state}` as MessageKey)}
        </span>
        <Show when={props.onOpen} fallback={<h3 class="task-card__title">{title()}</h3>}>
          <button class="task-card__title" type="button" onClick={() => props.onOpen?.(props.task)}>
            {title()}
          </button>
        </Show>
      </header>
      <dl class="task-card__facts">
        <div>
          <dt>{t("task.owner")}</dt>
          <dd>{userName(props.task.owner)}</dd>
        </div>
        <div>
          <dt>{t("task.assignee")}</dt>
          <dd>{props.task.assignee ? botName(props.task.assignee) : t("task.unassigned")}</dd>
        </div>
        <Show when={props.task.active_run}>
          {(run) => (
            <div>
              <dt>{t("task.activeRun")}</dt>
              <dd>{run()}</dd>
            </div>
          )}
        </Show>
      </dl>
      <div class="task-card__labels">
        <div class="task-card__label">
          <span class="task-card__label-title">{t("task.tags")}</span>
          <Show when={props.task.tags.length > 0} fallback={<span>{t("task.noTags")}</span>}>
            <span class="task-card__tags">
              <For each={props.task.tags}>
                {(tag) => <span class="task-card__tag badge">{tag}</span>}
              </For>
            </span>
          </Show>
        </div>
        <div class="task-card__label">
          <span class="task-card__label-title">{t("task.needs")}</span>
          <Show when={props.task.needs.length > 0} fallback={<span>{t("task.noNeeds")}</span>}>
            <span class="task-card__needs">
              <For each={props.task.needs}>{(need) => <span>{needTitle(need)}</span>}</For>
            </span>
          </Show>
        </div>
      </div>
      <Show when={error()}>
        {(said) => (
          <p class="task-card__error" role="alert">
            {said()}
          </p>
        )}
      </Show>
      <Show when={manageable() || reopenable()}>
        <div class="task-card__actions">
          <Show when={manageable()}>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={busy()}
              onClick={() => props.onEdit(props.task)}
            >
              {t("task.edit")}
            </button>
          </Show>
          <Show when={cancellable()}>
            <InlineConfirm
              armed={armedCancel()}
              actionClass="btn btn--danger task-card__cancel"
              label={t("task.cancel")}
              confirmLabel={t("task.cancel")}
              hint={t("approval.caution.notUndoable")}
              disabled={busy()}
              onArm={() => setArmedCancel(true)}
              onCancel={() => setArmedCancel(false)}
              onConfirm={async () => {
                if (await change("task_cancel")) setArmedCancel(false);
              }}
            />
          </Show>
          <Show when={reopenable()}>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={busy()}
              onClick={() => void change("task_reopen")}
            >
              {t("task.reopen")}
            </button>
          </Show>
        </div>
      </Show>
    </article>
  );
}
