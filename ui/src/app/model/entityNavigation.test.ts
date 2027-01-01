import { createRoot, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { createBoardsStore } from "@/pages/boards";
import type { ChatState, createChatRuntime } from "@/pages/chat";
import type { BoardView, ResolvedEntity, TaskView } from "@/shared/api";
import type { TaskTarget } from "@/shared/lib/domain";
import {
  createEntityNavigation,
  type EntityFileOverlay,
  type EntityNavigationDeps,
} from "./entityNavigation";
import type { createAppNavigation } from "./navigation";
import type { Screen } from "./route";
import { createTaskCardController, type TaskCardController } from "./taskCard";

const board = {
  board: "board1",
  name: "Launch Board",
  owner: "u1",
  standalone: true,
  archived: false,
} as BoardView;

const screen: Screen = {
  chat: null,
  view: "chats",
  settings: false,
  search: false,
  section: null,
  bot: null,
  board: null,
};

function resolvedThread(id: string, extra: Partial<ResolvedEntity> = {}): ResolvedEntity {
  return {
    id,
    kind: "thread",
    title: "Bound thread",
    container_id: board.board,
    container_kind: "board",
    navigable: true,
    ...extra,
  };
}

function resolvedFile(id: string, name: string): ResolvedEntity {
  return {
    id,
    kind: "file",
    title: name,
    container_id: board.board,
    container_kind: "board",
    media_type: "image/png",
    navigable: true,
  };
}

function resolvedBoard(id: string): ResolvedEntity {
  return { id, kind: "board", title: "Another Board", navigable: true };
}

function createHarness(tasks: TaskView[] = []) {
  const openedBoards: Array<{ board: string; options: unknown }> = [];
  const openedThreads: Array<{ group: string; thread: string }> = [];
  const overlays: EntityFileOverlay[] = [];
  const suspendTriage = vi.fn();
  let taskCard!: TaskCardController;
  let entityNavigation!: ReturnType<typeof createEntityNavigation>;
  const dispose = createRoot((stop) => {
    taskCard = createTaskCardController({
      isMobile: () => false,
      screen: () => screen,
      noteNavigation: () => {},
    });
    const navigation = {
      openTaskCard: (
        target: TaskTarget,
        options: Parameters<TaskCardController["open"]>[1],
        snapshot: TaskView | null,
        containerBoard: BoardView | null,
      ) => {
        taskCard.open(target, options, { task: snapshot, board: containerBoard });
      },
      openBoardTarget: async (boardId: string, options: unknown) => {
        openedBoards.push({ board: boardId, options });
        return null;
      },
      openGroupThreadTarget: async (groupId: string, thread: string) => {
        openedThreads.push({ group: groupId, thread });
      },
    } as unknown as ReturnType<typeof createAppNavigation>;
    const deps: EntityNavigationDeps = {
      boards: { tasks: () => tasks } as unknown as ReturnType<typeof createBoardsStore>,
      allBoards: () => [board],
      chatState: { groups: [], bots: [] } as unknown as ChatState,
      chatRuntime: {} as ReturnType<typeof createChatRuntime>,
      navigation,
      taskCard,
      view: () => "chats",
      setStrayPage: () => {},
      setFileOverlay: (overlay) => overlays.push(overlay),
      suspendTriage,
    };
    entityNavigation = createEntityNavigation(deps);
    flush();
    return stop;
  });
  return {
    taskCard,
    entityNavigation,
    openedBoards,
    openedThreads,
    overlays,
    suspendTriage,
    dispose,
  };
}

afterEach(() => {
  history.replaceState(null, "", "/");
});

describe("entityNavigation", () => {
  it("opens the bound Task card directly when a Board thread's tasks are not loaded", async () => {
    const harness = createHarness([]);
    try {
      await harness.entityNavigation.openResolvedEntity(
        resolvedThread("thread1", { bound_task_id: "t1" }),
      );

      expect(harness.taskCard.state()).toMatchObject({
        target: {
          kind: "board",
          container: board.board,
          task: "t1",
          thread: "thread1",
        },
        initialTask: null,
        containerBoard: board,
      });
      expect(harness.openedBoards).toEqual([]);
    } finally {
      harness.dispose();
    }
  });

  it("falls back to the Board when a Board thread has no bound Task", async () => {
    const harness = createHarness([]);
    try {
      await harness.entityNavigation.openResolvedEntity(resolvedThread("thread2"));

      expect(harness.taskCard.state()).toBeNull();
      expect(harness.openedBoards).toEqual([{ board: board.board, options: { quiet: true } }]);
    } finally {
      harness.dispose();
    }
  });

  it("keeps the Thread id when opening a Group Thread outside the in-memory Group list", async () => {
    const harness = createHarness([]);
    try {
      await harness.entityNavigation.openResolvedEntity({
        id: "thread-archived",
        kind: "thread",
        title: "Archived topic",
        container_id: "g-archived",
        container_kind: "group",
        navigable: true,
      });
      expect(harness.openedThreads).toEqual([{ group: "g-archived", thread: "thread-archived" }]);
      expect(harness.openedBoards).toEqual([]);
    } finally {
      harness.dispose();
    }
  });

  it("keeps a loaded Task snapshot when the Board list already holds the bound Task", async () => {
    const task = {
      task: "t1",
      group: board.board,
      root_message: "thread1",
      thread: "thread1",
      owner: "u1",
      assignee: null,
      tags: [],
      needs: [],
      state: "ready",
      active_run: null,
      claimed_by: null,
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    } as TaskView;
    const harness = createHarness([task]);
    try {
      await harness.entityNavigation.openResolvedEntity(
        resolvedThread("thread1", { bound_task_id: "t1" }),
      );

      expect(harness.taskCard.state()).toMatchObject({
        target: { kind: "board", container: board.board, task: "t1", thread: "thread1" },
        initialTask: task,
        containerBoard: board,
      });
      expect(harness.openedBoards).toEqual([]);
    } finally {
      harness.dispose();
    }
  });

  it("opens a file overlay without closing the Task card, while other kinds close it first", async () => {
    const harness = createHarness([]);
    try {
      harness.taskCard.open(
        { kind: "board", container: board.board, task: "t1", thread: "thread1" },
        {},
      );
      flush();
      expect(harness.taskCard.state()).not.toBeNull();

      harness.entityNavigation.openEntity(resolvedFile("f1", "diagram.png"));
      expect(harness.overlays).toEqual([{ kind: "lightbox", id: "f1", name: "diagram.png" }]);
      expect(harness.taskCard.state()).not.toBeNull();

      harness.entityNavigation.openEntity(resolvedBoard("board2"));
      await Promise.resolve();
      expect(harness.taskCard.state()).toBeNull();
      expect(harness.openedBoards).toEqual([{ board: "board2", options: { quiet: true } }]);
    } finally {
      harness.dispose();
    }
  });

  it("suspends triage for non-file navigation but not for a file overlay", () => {
    const harness = createHarness([]);
    try {
      harness.entityNavigation.openEntity(resolvedFile("f1", "diagram.png"));
      expect(harness.suspendTriage).not.toHaveBeenCalled();
      harness.entityNavigation.openEntity(resolvedBoard("board2"));
      expect(harness.suspendTriage).toHaveBeenCalledTimes(1);
    } finally {
      harness.dispose();
    }
  });
});
