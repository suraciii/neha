import type { Account, BoardView, Bot, Group, TaskView } from "@/shared/api";
import { canManageBoard, canManageBoardTask, canPostBoard } from "./boards";
import { canManageGroup, canManageTask, canPostGroup } from "./groupAuthority";
import { isSoloOwnerBoard, isSoloOwnerGroup } from "./soloContainer";
import type { TaskSourceKind } from "./taskCard";
import { taskExecutor } from "./tasks";

export interface TaskPermissions {
  archived: boolean;
  soloOwner: boolean;
  canPost: boolean;
  canManage: boolean;
  canManageTask: boolean;
  canSetState: boolean;
  canComplete: boolean;
  canStop: boolean;
  canCancel: boolean;
  canReopen: boolean;
  canArchive: boolean;
  canUnarchive: boolean;
}

// The Task card's one permission table. A standalone Board runs through its
// Grants; a Group Task uses Group authority. Every mutation also requires an
// unarchived container; reopening additionally requires the Task owner and
// posting authority, matching the record's checks.
export function taskPermissions(input: {
  kind: TaskSourceKind;
  board?: BoardView | null;
  group?: Group | null;
  task: TaskView;
  account: Account;
  // The owner of the Bot working the Task now, when known.
  botOwner?: string | null;
}): TaskPermissions {
  const { task, account, botOwner } = input;
  const taskArchived = task.archived_at != null;
  const terminal = task.state === "completed" || task.state === "canceled";
  const activeRun =
    task.active_run !== null &&
    (task.state === "claimed" || task.state === "in_progress" || task.state === "blocked");
  const runOwner = task.owner === account.id || (botOwner != null && botOwner === account.id);
  const reopenableState = task.state === "completed" || task.state === "failed";
  const completableState =
    task.state !== "completed" && task.state !== "canceled" && task.state !== "paused";

  if (input.kind === "board") {
    const board = input.board ?? null;
    const archived = board?.archived === true;
    const grantPost = board !== null && canPostBoard(board, account);
    const manage = board !== null && canManageBoard(board, account);
    const containerManageTask = !archived && canManageBoardTask(board, account, task);
    const manageTask = containerManageTask && !taskArchived;
    return {
      archived,
      soloOwner: board !== null && isSoloOwnerBoard(board, account.id),
      canPost: grantPost && !archived,
      canManage: manage,
      canManageTask: manageTask,
      // State changes cover every non-canceled Task, including in_progress
      // and the completed -> in_progress reopen transition.
      canSetState: manageTask && task.state !== "canceled",
      canComplete: !archived && manageTask && completableState,
      canStop: !archived && !taskArchived && activeRun && (runOwner || manage),
      canCancel: manageTask && task.state !== "completed" && task.state !== "canceled",
      canReopen:
        !archived && !taskArchived && grantPost && task.owner === account.id && reopenableState,
      canArchive: containerManageTask && !taskArchived && terminal,
      canUnarchive: !archived && taskArchived && (grantPost || manage),
    };
  }

  const group = input.group ?? null;
  const archived = group?.archived === true;
  const post = group !== null && !archived && canPostGroup(group, account);
  const manage = group !== null && canManageGroup(group, account);
  const containerManageTask = group !== null && !archived && canManageTask(group, account, task);
  const manageTask = containerManageTask && !taskArchived;
  return {
    archived,
    soloOwner: group !== null && !archived && isSoloOwnerGroup(group, account.id),
    canPost: post,
    canManage: manage,
    canManageTask: manageTask,
    canSetState: manageTask && task.state !== "canceled",
    canComplete: !archived && manageTask && completableState,
    canStop: !archived && !taskArchived && activeRun && (runOwner || manage),
    canCancel:
      manageTask &&
      task.state !== "completed" &&
      task.state !== "failed" &&
      task.state !== "canceled",
    canReopen: post && !taskArchived && task.owner === account.id && reopenableState,
    canArchive: containerManageTask && (post || manage) && !taskArchived && terminal,
    canUnarchive: !archived && taskArchived && (post || manage),
  };
}

// The owner of the Bot working the Task now, read from the Bots this surface
// already holds. A Task surface needs no extra request to know who may act:
// the Executor's owner joins the Task owner for stop and reopen.
export function taskBotOwner(task: TaskView, bots: readonly Bot[]): string | null {
  const executor = taskExecutor(task);
  if (executor === null) return null;
  return bots.find((bot) => bot.id === executor)?.owner ?? null;
}
