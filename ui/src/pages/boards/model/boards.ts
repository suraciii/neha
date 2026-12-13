// The Boards the signed-in User may read. The shell holds one store so the
// roster and the Boards surfaces name the same lists, and any Board event
// reads them again.
import { createEffect, createSignal } from "solid-js";
import type { BoardView, Commands } from "@/shared/api";
import { messageFor } from "@/shared/lib/errors";

export type BoardsStatus = "loading" | "ready" | "error";

interface BoardsStoreDeps {
  commands: Commands;
  // Whether the signed-in workspace is ready to answer commands.
  ready: () => boolean;
  // Moves when a Board, Task, or Canvas event arrives.
  events: () => number;
}

export interface BoardsStore {
  active: () => BoardView[];
  archived: () => BoardView[];
  status: () => BoardsStatus;
  error: () => string | null;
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
  const [status, setStatus] = createSignal<BoardsStatus>("loading");
  const [error, setError] = createSignal<string | null>(null);
  let generation = 0;
  let loaded = false;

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
      setActive((Array.isArray(live) ? live : []).filter((board) => board.standalone !== false));
      setArchived((Array.isArray(gone) ? gone : []).filter((board) => board.standalone !== false));
      setError(null);
      setStatus("ready");
      loaded = true;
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
    loaded = false;
    setActive([]);
    setArchived([]);
    setStatus("loading");
    setError(null);
  }

  createEffect(
    () => [deps.ready(), deps.events()] as const,
    ([ready]) => {
      if (!ready) return;
      void refresh();
    },
  );

  return { active, archived, status, error, refresh, reset };
}
