// The shell's Board dialogs and lifecycle writes: the new-Board form (and the
// Task form it can return to), the Board settings/info sheets, the
// Archive/Delete confirmation, the Board request inbox, and the refresh/archive
// operations they share with the Boards page and the roster.
import type { Setter } from "solid-js";
import { createSignal, untrack } from "solid-js";
import { boardCommandError, type createBoardsStore } from "@/pages/boards";
import type { BoardView, Commands } from "@/shared/api";
import { createHistoryDialog } from "@/shared/lib/navigation";

export interface BoardDialogsDeps {
  commands: Commands;
  boards: ReturnType<typeof createBoardsStore>;
  setBoardEvents: Setter<number>;
  refreshAttention: () => void;
  view: () => string;
  board: () => string | null;
  closeBoard: () => void;
  allBoards: () => BoardView[];
  isMobile: () => boolean;
  onInboxBack?: () => boolean;
  inboxSuspended?: () => boolean;
}

export function createBoardDialogs(deps: BoardDialogsDeps) {
  const { boards } = deps;
  const [newBoardOpen, setNewBoardOpen] = createSignal(false);
  const [boardInboxFocus, setBoardInboxFocus] = createSignal<string | null>(null);
  // The Task form waiting for the Board it asked to create. It stays mounted
  // while the Board form covers it, so the answer returns straight to it.
  const [boardReturn, setBoardReturn] = createSignal<((created: string | null) => void) | null>(
    null,
  );
  // Board row actions from the roster share the shell's settings sheet,
  // information dialog, and Archive/Delete confirmation.
  const [boardSettings, setBoardSettings] = createSignal<{
    board: string;
    tab: "settings" | "share";
  } | null>(null);
  const [boardInfo, setBoardInfo] = createSignal<string | null>(null);
  const [boardConfirm, setBoardConfirm] = createSignal<{
    board: BoardView;
    action: "archive" | "delete";
  } | null>(null);

  function openBoardForm(onFinished?: (created: string | null) => void): void {
    setBoardReturn(() => onFinished ?? null);
    setNewBoardOpen(true);
  }

  function closeBoardForm(created: string | null): void {
    setNewBoardOpen(false);
    const answer = untrack(boardReturn);
    setBoardReturn(null);
    answer?.(created);
  }

  function resetBoardForm(): void {
    setNewBoardOpen(false);
    setBoardReturn(null);
  }

  // Open Board sheets belong to the signed-in session that opened them;
  // switching or ending the session clears them so they never leak across.
  function resetDialogs(): void {
    setBoardSettings(null);
    setBoardInfo(null);
    setBoardConfirm(null);
    setBoardInboxFocus(null);
  }

  // A Board row action reads the Board from the shell's own lists, so the
  // screens that follow see the latest name, archive state, and permissions.
  const boardById = (id: string | null | undefined) =>
    id === null || id === undefined
      ? null
      : (deps.allBoards().find((known) => known.board === id) ?? null);

  function openBoardSettings(target: BoardView, tab: "settings" | "share"): void {
    setBoardSettings({ board: target.board, tab });
  }

  function openBoardInfo(target: BoardView): void {
    setBoardInfo(target.board);
  }

  function confirmBoardArchive(target: BoardView): void {
    setBoardConfirm({ board: target, action: "archive" });
  }

  function confirmBoardDelete(target: BoardView): void {
    setBoardConfirm({ board: target, action: "delete" });
  }

  // Board lifecycle writes refresh the lists and the open Board, and a deleted
  // Board that was on screen leaves it for the surface it was opened from.
  async function archiveBoard(target: BoardView): Promise<string | null> {
    try {
      await deps.commands.command("board_archive", { board: target.board, archived: true });
      await boards.refresh();
      deps.setBoardEvents((count) => count + 1);
      deps.refreshAttention();
      return null;
    } catch (reason) {
      return boardCommandError(reason);
    }
  }

  async function restoreBoard(target: BoardView): Promise<string | null> {
    try {
      await deps.commands.command("board_archive", { board: target.board, archived: false });
      await boards.refresh();
      deps.setBoardEvents((count) => count + 1);
      deps.refreshAttention();
      return null;
    } catch (reason) {
      return boardCommandError(reason);
    }
  }

  async function deleteBoard(target: BoardView): Promise<string | null> {
    try {
      await deps.commands.command("board_delete", { board: target.board });
      deps.boards.detailCache.evict(target.board);
      await boards.refresh();
      deps.setBoardEvents((count) => count + 1);
      deps.refreshAttention();
      if (deps.view() === "board" && deps.board() === target.board) deps.closeBoard();
      return null;
    } catch (reason) {
      return boardCommandError(reason);
    }
  }

  async function refreshBoardSheet(): Promise<void> {
    await boards.refresh();
    deps.setBoardEvents((count) => count + 1);
  }

  const boardInbox = createHistoryDialog({
    isMobile: deps.isMobile,
    key: "BoardInbox",
    onBack: () => deps.onInboxBack?.() ?? false,
    suspended: deps.inboxSuspended,
  });

  function showBoardInbox(focusAttentionId: string | null = null): void {
    setBoardInboxFocus(focusAttentionId);
    boardInbox.show();
  }

  function clearBoardInboxFocus(): void {
    setBoardInboxFocus(null);
  }

  return {
    newBoardOpen,
    boardReturn,
    boardSettings,
    setBoardSettings,
    boardInfo,
    setBoardInfo,
    boardConfirm,
    setBoardConfirm,
    boardInbox,
    boardInboxFocus,
    showBoardInbox,
    clearBoardInboxFocus,
    openBoardForm,
    closeBoardForm,
    resetBoardForm,
    resetDialogs,
    boardById,
    openBoardSettings,
    openBoardInfo,
    confirmBoardArchive,
    confirmBoardDelete,
    archiveBoard,
    restoreBoard,
    deleteBoard,
    refreshBoardSheet,
  };
}
