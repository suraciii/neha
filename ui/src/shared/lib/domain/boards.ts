import type { Account, BoardView, Bot, GroupRole, TaskView } from "@/shared/api";

// Where a Search result lands inside a standalone Board: the Task Thread a
// Message lives in, the File Outputs shows, or the Canvas document it names.
export interface BoardFocus {
  message?: string | null;
  file?: string | null;
  task?: string | null;
  tab?: "tasks" | "canvas" | "outputs";
}

// One focus request. The counter lets the same result be opened again after
// the reader walked away and came back.
export interface BoardFocusRequest extends BoardFocus {
  request: number;
}

// A Board's Grants are its only permission authority. The owner holds Manage
// implicitly; a User member or Everyone holds the role it was granted.
export function boardRole(board: BoardView | null | undefined, account: Account): GroupRole | null {
  if (!board) return null;
  if (board.owner === account.id) return "manage";
  const member = board.members.find(
    (known) => known.member.kind === "user" && known.member.id === account.id,
  );
  return member?.role ?? board.everyone ?? null;
}

export function canReadBoard(board: BoardView | null | undefined, account: Account): boolean {
  return boardRole(board, account) !== null;
}

export function canPostBoard(board: BoardView | null | undefined, account: Account): boolean {
  const role = boardRole(board, account);
  return role === "post" || role === "manage";
}

export function canManageBoard(board: BoardView | null | undefined, account: Account): boolean {
  return boardRole(board, account) === "manage";
}

// A Task's owner or a Board manager may change it; the Board's Grants decide
// the manager half.
export function canManageBoardTask(
  board: BoardView | null | undefined,
  account: Account,
  task: { owner: string },
): boolean {
  return task.owner === account.id || canManageBoard(board, account);
}

// The Bots a Board Task may name: Board Bot Grants with Post, offered only
// when this User may use the Bot.
export function assignableBoardBots(board: BoardView | null | undefined, bots: Bot[]): Bot[] {
  if (!board) return [];
  return board.members.flatMap((member) =>
    member.member.kind === "bot" && member.role === "post"
      ? bots.filter((bot) => bot.id === member.member.id)
      : [],
  );
}

// Tasks that a Board can still move: canceled is terminal, and a Task already
// done is reopened rather than canceled.
export function boardTaskSettled(task: TaskView): boolean {
  return task.state === "completed" || task.state === "failed" || task.state === "canceled";
}
