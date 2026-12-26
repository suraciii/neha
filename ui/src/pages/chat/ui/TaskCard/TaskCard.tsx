import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { Account, Bot, Commands, Group, TaskView, User } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import { assignableBots, taskBotOwner, taskPermissions, taskTitle } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { isContextMenuKey, shouldYieldToNativeContextMenu } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { TaskCardMenu, taskMenuActionCount } from "@/widgets/task-lanes";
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
  onEdit: (task: TaskView, options?: { thenSetReady?: boolean }) => void;
  onChanged: () => void;
  onOpen?: (task: TaskView) => void;
  // A separate "Open Group Thread" action. A Group TaskCard's Open Task already
  // opens its Thread, so the source item appears only when a caller offers a
  // distinct destination.
  onOpenSource?: (task: TaskView) => void;
}

// The Task Card on a Group Thread root. Authority comes from the Group and the
// Task owner; a reader without it sees the same facts and no mutation control.
export default function TaskCard(props: TaskCardProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  // Cancelling is not reversible, so the card asks twice before it writes.
  const [armedCancel, setArmedCancel] = createSignal(false);
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [menuPoint, setMenuPoint] = createSignal<{ x: number; y: number } | null>(null);
  const [menuAnchor, setMenuAnchor] = createSignal<HTMLElement>();
  let moreButton: HTMLButtonElement | undefined;
  // The card's inline controls and its quick menu share one permission table,
  // the same one the Task dialog's header menu reads.
  const permissions = createMemo(() =>
    taskPermissions({
      kind: "group",
      group: props.group,
      task: props.task,
      account: props.account,
      botOwner: taskBotOwner(props.task, props.bots),
    }),
  );
  const manageable = () => permissions().canManageTask;
  const settable = () => permissions().canSetState;
  const cancellable = () => permissions().canCancel;
  const reopenable = () => permissions().canReopen;
  const reopenLabel = () => (props.task.state === "failed" ? t("task.retry") : t("task.reopen"));
  const source = () =>
    props.onOpenSource === undefined
      ? null
      : { kind: "group" as const, onOpen: props.onOpenSource };
  const menuAvailable = () =>
    taskMenuActionCount({
      permissions: permissions(),
      canOpen: props.onOpen !== undefined,
      canEdit: props.onEdit !== undefined,
      hasSource: source() !== null,
    }) >= 2;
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

  async function setState(state: "draft" | "ready"): Promise<void> {
    if (busy()) return;
    const needsPlainGroupAssignee =
      state === "ready" && !props.group.board_id && !props.task.assignee;
    const groupBots = needsPlainGroupAssignee ? assignableBots(props.group, props.bots) : [];
    if (needsPlainGroupAssignee && groupBots.length === 0) {
      setError(t("task.create.noAssignee"));
      return;
    }
    if (needsPlainGroupAssignee && groupBots.length > 1) {
      setError(null);
      props.onEdit(props.task, { thenSetReady: true });
      return;
    }
    let updatedAssignee = false;
    setBusy(true);
    setError(null);
    try {
      if (needsPlainGroupAssignee && groupBots.length === 1 && groupBots[0]) {
        await props.commands.command("task_update", {
          task: props.task.task,
          assignee: groupBots[0].id,
        });
        updatedAssignee = true;
      }
      await props.commands.command("task_set_state", { task: props.task.task, state });
      props.onChanged();
    } catch (reason) {
      if (updatedAssignee) props.onChanged();
      setError(messageFor(reason));
    } finally {
      setBusy(false);
    }
  }

  // A live update that drops the card below two actions closes an open menu
  // cleanly so a later permission change never reopens it spontaneously.
  createEffect(
    () => menuOpen() && !menuAvailable(),
    (unavailable) => {
      if (unavailable) setMenuOpen(false);
    },
  );

  // The menu anchors to whatever control the reader opened it from, so Esc
  // hands the keyboard back there; a right-click on the card's body falls back
  // to the quiet `...` action.
  function openMenu(point: { x: number; y: number } | null, anchor?: HTMLElement): boolean {
    const target = anchor ?? moreButton;
    if (!menuAvailable() || target === undefined) return false;
    setMenuPoint(point);
    setMenuAnchor(target);
    setMenuOpen(true);
    return true;
  }

  function triggerAnchor(target: EventTarget | null): HTMLElement | undefined {
    if (target instanceof Element) {
      const control = target.closest<HTMLElement>("button, a, [tabindex]");
      if (control !== null) return control;
    }
    return moreButton;
  }

  return (
    <article
      class="task-card"
      data-task={props.task.task}
      onContextMenu={(event) => {
        if (shouldYieldToNativeContextMenu(event)) return;
        if (!openMenu({ x: event.clientX, y: event.clientY }, triggerAnchor(event.target))) return;
        event.preventDefault();
      }}
      onKeyDown={(event) => {
        if (!isContextMenuKey(event)) return;
        if (!openMenu(null, triggerAnchor(event.target))) return;
        event.preventDefault();
      }}
    >
      <header class="task-card__head">
        <Badge class={`task-card__state task-card__state--${props.task.state}`}>
          {t(`task.state.${props.task.state}` as MessageKey)}
        </Badge>
        <Show when={props.onOpen} fallback={<h3 class="task-card__title">{title()}</h3>}>
          <button
            class="task-card__title"
            type="button"
            aria-keyshortcuts={menuAvailable() ? "ContextMenu Shift+F10" : undefined}
            onClick={() => {
              setMenuOpen(false);
              props.onOpen?.(props.task);
            }}
          >
            {title()}
          </button>
        </Show>
        <Show when={menuAvailable()}>
          <IconButton
            ref={(element) => {
              moreButton = element;
            }}
            icon="more"
            size="sm"
            class="task-card__more"
            label={t("task.menu.label", { name: title() })}
            data-task-menu={props.task.task}
            ariaHasPopup="menu"
            ariaExpanded={menuOpen()}
            onClick={(event) => {
              if (menuOpen()) setMenuOpen(false);
              else openMenu(null, event.currentTarget);
            }}
          />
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
                {(tag) => <Badge class="task-card__tag">{tag}</Badge>}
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
      <Show when={manageable() || cancellable() || reopenable() || settable()}>
        <div class="task-card__actions">
          <Show when={settable() && props.task.state === "draft"}>
            <Button variant="primary" disabled={busy()} onClick={() => void setState("ready")}>
              {t("task.setState.toReady")}
            </Button>
          </Show>
          <Show when={manageable()}>
            <Button disabled={busy()} onClick={() => props.onEdit(props.task)}>
              {t("task.edit")}
            </Button>
          </Show>
          <Show when={cancellable()}>
            <InlineConfirm
              armed={armedCancel()}
              actionVariant="danger"
              actionClass="task-card__cancel"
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
            <Button disabled={busy()} onClick={() => void change("task_reopen")}>
              {reopenLabel()}
            </Button>
          </Show>
        </div>
      </Show>
      <TaskCardMenu
        open={menuOpen() && menuAvailable()}
        anchor={menuAnchor()}
        point={menuPoint()}
        task={props.task}
        title={title()}
        permissions={permissions()}
        commands={props.commands}
        source={source()}
        onClose={() => setMenuOpen(false)}
        onOpen={props.onOpen}
        onEdit={props.onEdit}
        onSetReady={props.task.state === "draft" ? () => void setState("ready") : undefined}
        onChanged={() => {
          setError(null);
          props.onChanged();
        }}
        onError={(message) => setError(message)}
      />
    </article>
  );
}
