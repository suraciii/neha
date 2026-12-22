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
  canStop: boolean;
  canCancel: boolean;
  canReopen: boolean;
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
  const activeRun =
    task.active_run !== null && (task.state === "claimed" || task.state === "blocked");
  const runOwner = task.owner === account.id || (botOwner != null && botOwner === account.id);
  const reopenableState = task.state === "completed" || task.state === "failed";

  if (input.kind === "board") {
    const board = input.board ?? null;
    const archived = board?.archived === true;
    const grantPost = board !== null && canPostBoard(board, account);
    const manage = board !== null && canManageBoard(board, account);
    return {
      archived,
      soloOwner: board !== null && isSoloOwnerBoard(board, account.id),
      canPost: grantPost && !archived,
      canManage: manage,
      canManageTask: !archived && canManageBoardTask(board, account, task),
      canStop: !archived && activeRun && (runOwner || manage),
      canCancel:
        !archived &&
        canManageBoardTask(board, account, task) &&
        task.state !== "completed" &&
        task.state !== "canceled",
      canReopen: !archived && grantPost && task.owner === account.id && reopenableState,
    };
  }

  const group = input.group ?? null;
  const post = group !== null && canPostGroup(group, account);
  const manage = group !== null && canManageGroup(group, account);
  return {
    archived: false,
    soloOwner: group !== null && isSoloOwnerGroup(group, account.id),
    canPost: post,
    canManage: manage,
    canManageTask: group !== null && canManageTask(group, account, task),
    canStop: activeRun && (runOwner || manage),
    canCancel:
      group !== null &&
      canManageTask(group, account, task) &&
      task.state !== "completed" &&
      task.state !== "failed" &&
      task.state !== "canceled",
    canReopen: post && task.owner === account.id && reopenableState,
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
