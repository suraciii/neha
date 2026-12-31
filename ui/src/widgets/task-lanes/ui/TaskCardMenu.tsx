import type { JSX } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import type { Commands, TaskView } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { TaskPermissions } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import { type MenuCloseReason, MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import type { TaskMenuSource } from "../model/taskMenu";

export interface TaskCardMenuProps {
  open: boolean;
  anchor?: HTMLElement;
  point?: { x: number; y: number } | null;
  task: TaskView;
  // The Task's readable name, for the menu's accessible label.
  title: string;
  permissions: TaskPermissions | null;
  commands: Commands;
  // The source jump to offer, or null when this surface omits it.
  source?: TaskMenuSource | null;
  onClose: (reason: MenuCloseReason) => void;
  onOpen?: (task: TaskView) => void;
  onEdit?: (task: TaskView) => void;
  // Optional override for Draft -> Ready transitions (e.g. guiding assignee
  // selection on plain Groups before releasing a Draft Task).
  onSetReady?: (task: TaskView) => void;
  // Called after a Task command succeeds so the list can reread its Tasks.
  onChanged?: (task: TaskView) => void;
  // The host owns the visible error surface; no failure is swallowed here.
  onError?: (message: string, task: TaskView) => void;
  // Render the menu as the phone's bottom action sheet.
  sheet?: boolean;
  align?: "start" | "end";
  // Extra host entries, such as the Thread's Coding chat directory, after the
  // Task actions.
  extraItems?: JSX.Element;
}

// One Task's quick actions over any Task surface. The menu only accelerates
// the controls the Task card already offers: Open, the source jump, Edit,
// Complete, Stop, Retry/Reopen, and Cancel. Completing a Task with an active
// Run and Cancel confirm in the shared dialog rather than inline, and every
// write is refused while another write is settling.
export default function TaskCardMenu(props: TaskCardMenuProps) {
  const [busy, setBusy] = createSignal(false);
  const [confirmAction, setConfirmAction] = createSignal<"cancel" | "complete" | null>(null);
  const [confirmError, setConfirmError] = createSignal<string | null>(null);
  const label = () => t("task.menu.label", { name: props.title });
  const permissions = () => props.permissions;

  async function run(command: () => Promise<unknown>): Promise<void> {
    if (busy()) return;
    const task = props.task;
    setBusy(true);
    try {
      await command();
      props.onChanged?.(task);
    } catch (reason) {
      props.onError?.(messageFor(reason), task);
    } finally {
      setBusy(false);
    }
  }

  async function cancel(): Promise<void> {
    if (busy()) return;
    const task = props.task;
    setBusy(true);
    setConfirmError(null);
    try {
      await props.commands.command("task_cancel", { task: task.task });
      setConfirmAction(null);
      props.onChanged?.(task);
    } catch (reason) {
      setConfirmError(messageFor(reason));
    } finally {
      setBusy(false);
    }
  }

  function requestComplete(): void {
    const task = props.task;
    if (task.active_run === null) {
      void run(() => props.commands.command("task_complete", { task: task.task }));
      return;
    }
    setConfirmError(null);
    setConfirmAction("complete");
  }

  async function complete(): Promise<void> {
    if (busy()) return;
    const task = props.task;
    setBusy(true);
    setConfirmError(null);
    try {
      await props.commands.command("task_complete", { task: task.task });
      setConfirmAction(null);
      props.onChanged?.(task);
    } catch (reason) {
      setConfirmError(messageFor(reason));
    } finally {
      setBusy(false);
    }
  }

  function stop(): void {
    const runId = props.task.active_run;
    if (runId === null) return;
    void run(() => props.commands.command("run_stop", { run: runId }));
  }

  function reopen(): void {
    const task = props.task;
    if (task.state === "failed") {
      void run(() => props.commands.command("task_reopen", { task: task.task }));
      return;
    }
    void run(() =>
      props.commands.command("task_set_state", { task: task.task, state: "in_progress" }),
    );
  }

  function setState(state: "draft" | "ready"): void {
    const task = props.task;
    if (state === "ready" && props.onSetReady) {
      props.onSetReady(task);
      return;
    }
    void run(() => props.commands.command("task_set_state", { task: task.task, state }));
  }

  function closeConfirm(): void {
    if (busy()) return;
    setConfirmAction(null);
    setConfirmError(null);
  }

  return (
    <>
      <MenuPanel
        anchor={props.anchor}
        point={props.point}
        open={props.open}
        sheet={props.sheet}
        label={label()}
        onClose={props.onClose}
        align={props.align ?? "start"}
        minWidth={200}
        maxWidth={280}
      >
        <Show when={props.onOpen}>
          <MenuItem
            label={t("task.menu.open")}
            icon="message"
            data-task-menu-action="open"
            onSelect={() => props.onOpen?.(props.task)}
          />
        </Show>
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
        <Show when={permissions()?.canSetState === true && props.task.state === "draft"}>
          <MenuItem
            label={t("task.setState.toReady")}
            icon="play"
            disabled={busy()}
            data-task-menu-action="set-ready"
            onSelect={() => setState("ready")}
          />
        </Show>
        <Show
          when={
            permissions()?.canSetState === true &&
            props.task.state !== "draft" &&
            props.task.state !== "canceled"
          }
        >
          <MenuItem
            label={t("task.setState.toDraft")}
            icon="edit"
            disabled={busy()}
            data-task-menu-action="set-draft"
            onSelect={() => setState("draft")}
          />
        </Show>
        <Show when={permissions()?.canManageTask === true && props.onEdit !== undefined}>
          <MenuItem
            label={t("task.edit")}
            icon="edit"
            data-task-menu-action="edit"
            onSelect={() => props.onEdit?.(props.task)}
          />
        </Show>
        <Show when={permissions()?.canComplete === true}>
          <MenuItem
            label={t("task.complete")}
            icon="check"
            disabled={busy()}
            data-task-menu-action="complete"
            onSelect={requestComplete}
          />
        </Show>
        <Show when={permissions()?.canStop === true}>
          <MenuItem
            label={t("chat.stop")}
            icon="stop"
            disabled={busy()}
            data-task-menu-action="stop"
            onSelect={stop}
          />
        </Show>
        <Show when={permissions()?.canReopen === true}>
          <MenuItem
            label={props.task.state === "failed" ? t("task.retry") : t("task.reopen")}
            icon="repeat"
            disabled={busy()}
            data-task-menu-action={props.task.state === "failed" ? "retry" : "reopen"}
            onSelect={reopen}
          />
        </Show>
        <Show when={permissions()?.canCancel === true}>
          <MenuSeparator />
          <MenuItem
            label={t("task.cancel")}
            icon="trash"
            danger
            disabled={busy()}
            data-task-menu-action="cancel"
            onSelect={() => {
              setConfirmError(null);
              setConfirmAction("cancel");
            }}
          />
        </Show>
        {props.extraItems}
      </MenuPanel>
      <Show when={confirmAction()}>
        {(action) => (
          <ConfirmDialog
            title={action() === "complete" ? t("task.complete.confirmTitle") : t("task.cancel")}
            message={
              action() === "complete"
                ? t("task.complete.confirmHint")
                : t("approval.caution.notUndoable")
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
