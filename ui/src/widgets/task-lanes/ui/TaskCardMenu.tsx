import type { JSX } from "@solidjs/web";
import { children, createEffect, createSignal, For, Show } from "solid-js";
import type { Commands, TaskView } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { TaskPermissions } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import type { IconName } from "@/shared/ui/Icon";
import { type MenuCloseReason, MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import { type TaskMenuActionId, type TaskMenuSource, taskMenuGroups } from "../model/taskMenu";

export interface TaskCardMenuProps {
  open: boolean;
  anchor?: HTMLElement;
  point?: { x: number; y: number } | null;
  menuId?: string;
  // Page-local menu surface class, passed through to the portaled MenuPanel.
  menuClass?: string;
  task: TaskView;
  // The Task's readable name, for the menu's accessible label.
  title: string;
  permissions: TaskPermissions | null;
  commands: Commands;
  // The source jump to offer, or null when this surface omits it.
  source?: TaskMenuSource | null;
  // The Task is readable, so its state history is offered even without write
  // permission and before any history read.
  canReadHistory?: boolean;
  onHistory?: (task: TaskView) => void;
  // A readable coding conversation exists for this Task's Thread.
  hasCoding?: boolean;
  onCoding?: (task: TaskView) => void;
  // Host-owned busy state shared with the conditional row's direct action.
  busy?: boolean;
  onBusyChange?: (busy: boolean) => void;
  onClose: (reason: MenuCloseReason) => void;
  onOpen?: (task: TaskView) => void;
  onEdit?: (task: TaskView) => void;
  // Copies the Task's Thread link; always offered as the first menu item.
  onCopyLink: (task: TaskView) => void;
  // Optional override for Draft/Paused -> Ready transitions (e.g. guiding
  // assignee selection on plain Groups before releasing a Draft Task). A
  // Promise keeps the menu's busy state held until the host finishes it.
  onSetReady?: (task: TaskView) => Promise<void> | void;
  // Called after a Task command succeeds so the list can reread its Tasks.
  onChanged?: (task: TaskView) => void;
  // The host owns the visible error surface; no failure is swallowed here.
  onError?: (message: string, task: TaskView) => void;
  // Render the menu as the phone's bottom action sheet.
  sheet?: boolean;
  align?: "start" | "end";
  // Extra host entries, after History and Coding but before the danger group.
  extraItems?: JSX.Element;
  // One host action that needs the MenuPanel's own context, such as the Thread
  // menu's jump to the owning Group.
  extraAction?: {
    label: string;
    icon: IconName;
    dataThreadAction?: string;
    onSelect: () => void;
  };
}

// One Task's quick actions over any Task surface. The visible items, order,
// separators, and availability come from the shared taskMenuGroups table so
// the Thread, Board card, and Task dialog never disagree. Completing a Task
// with an active Run and Cancel confirm in the shared dialog rather than
// inline, and every write is refused while another write is settling.
export default function TaskCardMenu(props: TaskCardMenuProps) {
  const [localBusy, setLocalBusy] = createSignal(false);
  const [confirmAction, setConfirmAction] = createSignal<"cancel" | "complete" | null>(null);
  const [confirmTask, setConfirmTask] = createSignal<TaskView | null>(null);
  const [confirmError, setConfirmError] = createSignal<string | null>(null);
  let requestToken = 0;
  createEffect(
    () => props.task.task,
    () => {
      requestToken += 1;
      setLocalBusy(false);
      setConfirmAction(null);
      setConfirmTask(null);
      setConfirmError(null);
    },
  );
  const label = () => t("task.menu.label", { name: props.title });
  const permissions = () => props.permissions;
  const busy = () => props.busy === true || localBusy();
  const extraItems = children(() => props.extraItems);
  const groups = () =>
    taskMenuGroups({
      permissions: permissions(),
      state: props.task.state,
      canOpen: props.onOpen !== undefined,
      canEdit: props.onEdit !== undefined,
      hasSource: props.source !== null && props.source !== undefined,
      canReadHistory: props.onHistory !== undefined && props.canReadHistory === true,
      hasCoding: props.onCoding !== undefined && props.hasCoding === true,
    });
  const hasPrimary = () => groups().primary.length > 0;
  const hasSecondary = () =>
    groups().secondary.length > 0 ||
    props.extraAction !== undefined ||
    extraItems.toArray().length > 0;
  const hasDanger = () => groups().danger.length > 0;

  function startBusy(shareBusy: boolean): number {
    const token = ++requestToken;
    setLocalBusy(true);
    if (shareBusy) props.onBusyChange?.(true);
    return token;
  }

  function finishBusy(shareBusy: boolean, token: number): void {
    if (token !== requestToken) return;
    setLocalBusy(false);
    if (shareBusy) props.onBusyChange?.(false);
  }

  async function run(
    command: () => Promise<unknown>,
    options: { shareBusy?: boolean; notifyChanged?: boolean } = {},
  ): Promise<void> {
    if (busy()) return;
    const task = props.task;
    const shareBusy = options.shareBusy !== false;
    const notifyChanged = options.notifyChanged !== false;
    const token = startBusy(shareBusy);
    try {
      await command();
      if (token === requestToken && notifyChanged) props.onChanged?.(task);
    } catch (reason) {
      if (token === requestToken) props.onError?.(messageFor(reason), task);
    } finally {
      finishBusy(shareBusy, token);
    }
  }

  function currentTask(expected: TaskView): TaskView | null {
    const current = props.task;
    return current.task === expected.task ? current : null;
  }

  async function cancel(): Promise<void> {
    const expected = confirmTask();
    if (busy() || expected === null) return;
    const task = currentTask(expected);
    if (task === null || permissions()?.canCancel !== true) {
      setConfirmAction(null);
      setConfirmTask(null);
      setConfirmError(null);
      return;
    }
    const token = startBusy(true);
    setConfirmError(null);
    try {
      await props.commands.command("task_cancel", { task: task.task });
      if (token !== requestToken) return;
      setConfirmAction(null);
      setConfirmTask(null);
      props.onChanged?.(task);
    } catch (reason) {
      if (token === requestToken) setConfirmError(messageFor(reason));
    } finally {
      finishBusy(true, token);
    }
  }

  function requestComplete(): void {
    const task = props.task;
    if (busy() || permissions()?.canComplete !== true) return;
    if (task.state === "completed" || task.state === "canceled") return;
    if (task.active_run === null) {
      void run(() => props.commands.command("task_complete", { task: task.task }));
      return;
    }
    setConfirmError(null);
    setConfirmTask(task);
    setConfirmAction("complete");
  }

  async function complete(): Promise<void> {
    const expected = confirmTask();
    if (busy() || expected === null) return;
    const task = currentTask(expected);
    if (task === null || permissions()?.canComplete !== true) {
      setConfirmAction(null);
      setConfirmTask(null);
      setConfirmError(null);
      return;
    }
    const token = startBusy(true);
    setConfirmError(null);
    try {
      await props.commands.command("task_complete", { task: task.task });
      if (token !== requestToken) return;
      setConfirmAction(null);
      setConfirmTask(null);
      props.onChanged?.(task);
    } catch (reason) {
      if (token === requestToken) setConfirmError(messageFor(reason));
    } finally {
      finishBusy(true, token);
    }
  }

  function requestCancel(): void {
    if (busy() || permissions()?.canCancel !== true) return;
    setConfirmError(null);
    setConfirmTask(props.task);
    setConfirmAction("cancel");
  }

  function stop(): void {
    if (busy() || permissions()?.canStop !== true) return;
    const runId = props.task.active_run;
    if (runId === null) return;
    void run(() => props.commands.command("run_stop", { run: runId }));
  }

  function reopen(): void {
    if (busy() || permissions()?.canReopen !== true) return;
    const task = props.task;
    if (task.state === "failed") {
      void run(() => props.commands.command("task_reopen", { task: task.task }));
      return;
    }
    if (task.state !== "completed") return;
    void run(() =>
      props.commands.command("task_set_state", { task: task.task, state: "in_progress" }),
    );
  }

  function setReady(): void {
    if (busy() || permissions()?.canSetState !== true) return;
    const task = props.task;
    if (task.state !== "draft" && task.state !== "paused") return;
    if (props.onSetReady) {
      // The host owns the Ready transition (assignee planning and refresh).
      void run(
        async () => {
          await props.onSetReady?.(task);
        },
        { shareBusy: false, notifyChanged: false },
      );
      return;
    }
    void run(() => props.commands.command("task_set_state", { task: task.task, state: "ready" }));
  }

  function closeConfirm(): void {
    if (busy()) return;
    setConfirmAction(null);
    setConfirmTask(null);
    setConfirmError(null);
  }

  function menuItem(id: TaskMenuActionId): JSX.Element {
    switch (id) {
      case "copyLink":
        return (
          <MenuItem
            label={t("page.link.copy")}
            icon="link"
            data-task-menu-action="copy-link"
            onSelect={() => props.onCopyLink(props.task)}
          />
        );
      case "complete":
        return (
          <MenuItem
            label={t("task.complete")}
            icon="check"
            disabled={busy()}
            data-task-menu-action="complete"
            onSelect={requestComplete}
          />
        );
      case "set-ready":
        return (
          <MenuItem
            label={t("task.setState.toReady")}
            icon="play"
            disabled={busy()}
            data-task-menu-action="set-ready"
            onSelect={setReady}
          />
        );
      case "retry":
      case "reopen":
        return (
          <MenuItem
            label={props.task.state === "failed" ? t("task.retry") : t("task.reopen")}
            icon="repeat"
            disabled={busy()}
            data-task-menu-action={props.task.state === "failed" ? "retry" : "reopen"}
            onSelect={reopen}
          />
        );
      case "stop":
        return (
          <MenuItem
            label={t("chat.stop")}
            icon="stop"
            disabled={busy()}
            data-task-menu-action="stop"
            onSelect={stop}
          />
        );
      case "open":
        return (
          <MenuItem
            label={t("task.menu.open")}
            icon="message"
            data-task-menu-action="open"
            onSelect={() => props.onOpen?.(props.task)}
          />
        );
      case "source":
        return (
          <Show when={props.source}>
            {(source) => (
              <MenuItem
                label={
                  source().kind === "board"
                    ? t("boards.dialog.viewInBoard")
                    : t("boards.dialog.openGroupThread")
                }
                icon={source().kind === "board" ? "kanban" : "users"}
                data-task-menu-action="source"
                onSelect={() => source().onOpen(props.task)}
              />
            )}
          </Show>
        );
      case "edit":
        return (
          <MenuItem
            label={t("task.edit")}
            icon="edit"
            disabled={busy()}
            data-task-menu-action="edit"
            onSelect={() => props.onEdit?.(props.task)}
          />
        );
      case "history":
        return (
          <MenuItem
            label={t("task.history")}
            icon="clock"
            data-task-menu-action="history"
            onSelect={() => props.onHistory?.(props.task)}
          />
        );
      case "coding":
        return (
          <MenuItem
            label={t("chat.coding.entry")}
            icon="coding"
            data-task-menu-action="coding"
            data-thread-action="coding"
            onSelect={() => props.onCoding?.(props.task)}
          />
        );
      case "archive":
        return (
          <MenuItem
            label={t("boards.task.archive")}
            icon="folder"
            disabled={busy()}
            data-task-menu-action="archive"
            onSelect={() =>
              void run(() =>
                props.commands.command("task_archive", {
                  task: props.task.task,
                  archived: true,
                }),
              )
            }
          />
        );
      case "unarchive":
        return (
          <MenuItem
            label={t("boards.task.unarchive")}
            icon="repeat"
            disabled={busy()}
            data-task-menu-action="unarchive"
            onSelect={() =>
              void run(() =>
                props.commands.command("task_archive", {
                  task: props.task.task,
                  archived: false,
                }),
              )
            }
          />
        );
      case "cancel":
        return (
          <MenuItem
            label={t("task.cancel")}
            icon="trash"
            danger
            disabled={busy()}
            data-task-menu-action="cancel"
            onSelect={requestCancel}
          />
        );
    }
  }

  return (
    <>
      <MenuPanel
        anchor={props.anchor}
        point={props.point}
        open={props.open}
        id={props.menuId}
        sheet={props.sheet}
        label={label()}
        onClose={props.onClose}
        align={props.align ?? "start"}
        minWidth={200}
        maxWidth={280}
        class={props.menuClass}
      >
        <For each={groups().primary}>{(id) => menuItem(id)}</For>
        <Show when={hasPrimary() && hasSecondary()}>
          <MenuSeparator />
        </Show>
        <For each={groups().secondary}>{(id) => menuItem(id)}</For>
        {extraItems()}
        <Show when={props.extraAction}>
          {(action) => (
            <MenuItem
              icon={action().icon}
              label={action().label}
              data-thread-action={action().dataThreadAction}
              onSelect={action().onSelect}
            />
          )}
        </Show>
        <Show when={(hasPrimary() || hasSecondary()) && hasDanger()}>
          <MenuSeparator />
        </Show>
        <For each={groups().danger}>{(id) => menuItem(id)}</For>
      </MenuPanel>
      <Show when={confirmAction()}>
        {(action) => (
          <ConfirmDialog
            title={action() === "complete" ? t("task.complete.confirmTitle") : t("task.cancel")}
            message={
              action() === "complete"
                ? t("task.complete.confirmHint")
                : t("task.cancel.confirmHint")
            }
            confirmLabel={action() === "complete" ? t("task.complete") : t("task.cancel")}
            cancelLabel={t("common.cancel")}
            tone={action() === "complete" ? undefined : "danger"}
            busy={busy()}
            error={confirmError() ?? undefined}
            onCancel={closeConfirm}
            onConfirm={() => void (action() === "complete" ? complete() : cancel())}
          />
        )}
      </Show>
    </>
  );
}
