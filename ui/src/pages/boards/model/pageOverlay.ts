import { createEffect, createSignal, onCleanup, onSettled, untrack } from "solid-js";
import { type BoundedHistoryBackHandle, stepHistoryBackBounded } from "@/shared/lib/navigation";

interface BoardPageState {
  board: string;
  page: string;
}

function recordedPage(board: string): string | null {
  if (board === "") return null;
  const state = history.state as { nehaBoardPage?: unknown } | null;
  const value = state?.nehaBoardPage;
  if (value === null || typeof value !== "object") return null;
  const candidate = value as Record<string, unknown>;
  if (candidate.board !== board || typeof candidate.page !== "string" || candidate.page === "") {
    return null;
  }
  return candidate.page;
}

// Holds an open PageViewer above a Board surface and pairs it with one browser
// history step so browser and Android Back closes the viewer before leaving the
// Board or Task Thread underneath.
export function createBoardPageOverlay(boardId: () => string) {
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  let lastBoard = "";
  let trigger: HTMLElement | null = null;
  let pushed = false;
  let cancelPendingClose: (() => void) | null = null;

  function settlePendingClose() {
    const cancel = cancelPendingClose;
    cancelPendingClose = null;
    cancel?.();
  }

  function restoreFocus() {
    const target = trigger;
    trigger = null;
    if (target?.isConnected) queueMicrotask(() => target.focus());
  }

  function open(page: string, source?: HTMLElement | null) {
    settlePendingClose();
    const board = untrack(boardId);
    lastBoard = board;
    trigger =
      source ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    setOpenPage(page);
    if (recordedPage(board) !== page) {
      const next: BoardPageState = { board, page };
      history.pushState({ ...(history.state ?? {}), nehaBoardPage: next }, "");
      pushed = true;
    }
  }

  function close(): void | Promise<void> {
    settlePendingClose();
    const board = lastBoard || untrack(boardId);
    if (untrack(openPage) === null) return;
    setOpenPage(null);
    restoreFocus();
    if (pushed && recordedPage(board) !== null) {
      pushed = false;
      return new Promise<void>((resolve) => {
        let settled = false;
        let handle: BoundedHistoryBackHandle | null = null;
        const settle = () => {
          if (settled) return;
          settled = true;
          if (cancelPendingClose === cancel) cancelPendingClose = null;
          resolve();
        };
        const cancel = () => {
          handle?.cancel();
          settle();
        };
        cancelPendingClose = cancel;
        handle = stepHistoryBackBounded(
          () => {
            // A restored tab at the start of its history can step nowhere:
            // history.back() leaves the entry in place and fires no popstate.
            if (untrack(openPage) === null && recordedPage(board) !== null) {
              history.replaceState({ ...(history.state ?? {}), nehaBoardPage: null }, "");
            }
            settle();
          },
          { onPopState: settle },
        );
      });
    }
    pushed = false;
    if (recordedPage(board) !== null) {
      history.replaceState({ ...(history.state ?? {}), nehaBoardPage: null }, "");
    }
  }

  createEffect(
    () => boardId(),
    (board, previous) => {
      lastBoard = board;
      if (previous !== undefined && previous !== board) {
        settlePendingClose();
        if (untrack(openPage) !== null) {
          setOpenPage(null);
          trigger = null;
          pushed = false;
        }
      }
      const restored = recordedPage(board);
      if (restored !== null) {
        setOpenPage(restored);
        pushed = true;
      }
    },
  );

  onSettled(() => {
    const onPopState = () => {
      const board = lastBoard;
      const next = recordedPage(board);
      if (next === untrack(openPage)) return;
      if (next === null) {
        pushed = false;
        setOpenPage(null);
        restoreFocus();
      } else {
        pushed = true;
        setOpenPage(next);
      }
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  });

  onCleanup(() => {
    settlePendingClose();
    if (recordedPage(lastBoard) !== null) {
      history.replaceState({ ...(history.state ?? {}), nehaBoardPage: null }, "");
    }
  });

  return { openPage, open, close };
}
