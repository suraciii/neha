import type { Account, BoardView, Bot, FileSummary, GroupRole, RecordEvent } from "@/shared/api";

// Where a Search result lands inside a standalone Board: the Task Thread a
// Message lives in, the File Library shows, or the Board's Canvas.
export interface BoardFocus {
  message?: string | null;
  file?: string | null;
  // Open one Page of the Board's Library in the Page viewer.
  page?: string | null;
  task?: string | null;
  // Open the Board's personal-request queue, optionally focusing one request.
  requests?: boolean;
  requestId?: string | null;
  tab?: "tasks" | "canvas" | "library";
  // Open the Board's settings/share sheet once the Board is readable.
  openShare?: boolean;
}

// One focus request. The counter lets the same result be opened again after
// the reader walked away and came back.
export interface BoardFocusRequest extends BoardFocus {
  request: number;
}

const ROLE_RANK: Record<GroupRole, number> = {
  read: 1,
  post: 2,
  manage: 3,
};

// A Board's Grants are its only permission authority. The owner holds Manage
// implicitly; any other User holds the higher of their individual Grant and
// Everyone, matching the Space's `GrantTable::user_role`.
export function boardRole(board: BoardView | null | undefined, account: Account): GroupRole | null {
  if (!board) return null;
  if (board.owner === account.id) return "manage";
  const member = board.members.find(
    (known) => known.member.kind === "user" && known.member.id === account.id,
  )?.role;
  const everyone = board.everyone;
  if (member === undefined) return everyone ?? null;
  if (everyone === undefined) return member;
  return ROLE_RANK[member] >= ROLE_RANK[everyone] ? member : everyone;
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

// A File in a Board Library may be removed by a Board manager, or by the User
// who uploaded it while they still hold Post, never on an archived Board.
export function canDeleteBoardFile(
  board: BoardView | null | undefined,
  account: Account,
  file: Pick<FileSummary, "author">,
): boolean {
  if (!board || !board.standalone || board.archived) return false;
  return (
    canManageBoard(board, account) ||
    (canPostBoard(board, account) && file.author.kind === "user" && file.author.id === account.id)
  );
}

// A Task's owner or a Board manager may change it, but only while the Board
// still grants the reader Post: the Space's task write path runs through
// `group_post`, so a demoted owner cannot edit or cancel either.
export function canManageBoardTask(
  board: BoardView | null | undefined,
  account: Account,
  task: { owner: string },
): boolean {
  return (
    canPostBoard(board, account) && (task.owner === account.id || canManageBoard(board, account))
  );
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

/**
 * Returns the Board ID whose cached state must be evicted for `accountId`
 * when a `neha.board.deleted` or `neha.board.grant_revoked` event arrives,
 * or `null` when the event does not revoke this viewer's access.
 */
export function revokedBoardIdForViewer(
  event: RecordEvent,
  accountId: string | null | undefined,
): string | null {
  if (event.kind === "neha.board.deleted") {
    return typeof event.data.board === "string" ? event.data.board : null;
  }
  if (event.kind === "neha.board.grant_revoked") {
    const boardId = typeof event.data.board === "string" ? event.data.board : null;
    if (boardId === null) return null;
    const principal = event.data.principal as { kind?: unknown; id?: unknown } | null | undefined;
    if (principal === null || typeof principal !== "object") return null;
    if (principal.kind === "everyone") return boardId;
    if (
      principal.kind === "user" &&
      typeof accountId === "string" &&
      accountId !== "" &&
      principal.id === accountId
    ) {
      return boardId;
    }
  }
  return null;
}
