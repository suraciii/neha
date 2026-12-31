// The Boards the signed-in User may read. The shell holds one store so the
// roster and the Boards surfaces name the same lists, and any Board event
// reads them again.
import { createEffect, createSignal, untrack } from "solid-js";
import type { BoardView, Commands, TaskView } from "@/shared/api";
import { messageFor } from "@/shared/lib/errors";
import { type BoardDetailCache, createBoardDetailCache } from "./boardDetailCache";

export type BoardsStatus = "loading" | "ready" | "error";

interface BoardsStoreDeps {
  commands: Commands;
  // Whether the signed-in workspace is ready to answer commands.
  ready: () => boolean;
  // Moves when a Board, Task, or Canvas event arrives.
  events: () => number;
  // Moves when a Task event arrives without changing the Board list itself.
  taskEvents?: () => number;
  // Notified after both Board list reads succeed with the authoritative ids.
  onBoardsSynced?: (readableBoardIds: readonly string[]) => void;
}

export interface BoardsStore {
  active: () => BoardView[];
  archived: () => BoardView[];
  tasks: () => TaskView[];
  status: () => BoardsStatus;
  error: () => string | null;
  // Whether the current Task list has answered since the last reset.
  tasksLoaded: () => boolean;
  // The Board detail snapshots the store owns for its signed-in session.
  detailCache: BoardDetailCache;
  refresh: () => Promise<boolean>;
  // Forgets every row when the signed-in workspace ends. The next account
  // must never see the previous account's Boards while its own read is in
  // flight or after that read fails.
  reset: () => void;
}

// Reads both Board lists. A failed read keeps the rows the store already holds
// and reports its refusal, so a surface never looks empty because a read failed.
export function createBoardsStore(deps: BoardsStoreDeps): BoardsStore {
  const [active, setActive] = createSignal<BoardView[]>([]);
  const [archived, setArchived] = createSignal<BoardView[]>([]);
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [status, setStatus] = createSignal<BoardsStatus>("loading");
  const [error, setError] = createSignal<string | null>(null);
  const [tasksLoaded, setTasksLoaded] = createSignal(false);
  const detailCache = createBoardDetailCache();
  let generation = 0;
  let tasksGeneration = 0;
  let loaded = false;

  async function refreshTasks(): Promise<void> {
    const current = ++tasksGeneration;
    try {
      const answer = await deps.commands.command("task_list", {});
      if (current !== tasksGeneration) return;
      setTasks(Array.isArray(answer) ? answer : []);
      setTasksLoaded(true);
    } catch {
      // Roster Task counts are secondary; keep the last known snapshot if a read fails.
    }
  }

  async function refresh(): Promise<boolean> {
    const current = ++generation;
    // A first read shows loading; a later event reads quietly over the rows the
    // reader already has.
    if (!loaded) setStatus("loading");
    try {
      const [live, gone] = await Promise.all([
        deps.commands.command("board_list", { archived: false }),
        deps.commands.command("board_list", { archived: true }),
      ]);
      if (current !== generation) return false;
      // A legacy Board attached to a Group is not a container this client
      // opens; its Group keeps the Tasks.
      const nextActive = (Array.isArray(live) ? live : []).filter(
        (board) => board.standalone !== false,
      );
      const nextArchived = (Array.isArray(gone) ? gone : []).filter(
        (board) => board.standalone !== false,
      );
      setActive(nextActive);
      setArchived(nextArchived);
      const readableBoardIds = [...nextActive, ...nextArchived].map((board) => board.board);
      detailCache.evictMissing(readableBoardIds);
      deps.onBoardsSynced?.(readableBoardIds);
      setError(null);
      setStatus("ready");
      loaded = true;
      if (nextActive.length > 0 || nextArchived.length > 0) {
        void refreshTasks();
      } else {
        tasksGeneration += 1;
        setTasks([]);
        setTasksLoaded(true);
      }
      return true;
    } catch (reason) {
      if (current !== generation) return false;
      setError(messageFor(reason));
      setStatus("error");
      return false;
    }
  }

  function reset(): void {
    generation += 1;
    tasksGeneration += 1;
    loaded = false;
    setActive([]);
    setArchived([]);
    setTasks([]);
    setTasksLoaded(false);
    setStatus("loading");
    setError(null);
    detailCache.reset();
  }

  createEffect(
    () => [deps.ready(), deps.events()] as const,
    ([ready]) => {
      if (!ready) return;
      void refresh();
    },
  );

  createEffect(
    () => [deps.ready(), deps.taskEvents?.() ?? 0] as const,
    ([ready], previous) => {
      if (!ready || previous === undefined) return;
      if (untrack(active).length === 0 && untrack(archived).length === 0) return;
      void refreshTasks();
    },
  );

  return {
    active,
    archived,
    tasks,
    status,
    error,
    tasksLoaded,
    detailCache,
    refresh,
    reset,
  };
}
