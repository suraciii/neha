// Opening a resolved Entity reference: a Thread/Task/Group/Board/Bot/Page/File
// target from a Card, a Chat link, or an answer. The shell composes this beside
// its navigation and task-card controllers so a failed open stays quiet.
import type { Setter } from "solid-js";
import {
  desktopFiles,
  downloadFileInBrowser,
  fileReaderKind,
  isSafeRasterImage,
} from "@/entities/file";
import type { createBoardsStore } from "@/pages/boards";
import { type ChatState, type createChatRuntime, requestPageOpen } from "@/pages/chat";
import type { BoardView, ResolvedEntity } from "@/shared/api";
import { openSpaceFileInDesktop } from "@/shared/desktop";
import type { TaskTarget } from "@/shared/lib/domain";
import type { createAppNavigation } from "./navigation";
import type { createTaskCardController } from "./taskCard";

export interface EntityFileOverlay {
  kind: "lightbox" | "document" | "pdf";
  id: string;
  name: string;
}

export interface EntityNavigationDeps {
  boards: ReturnType<typeof createBoardsStore>;
  allBoards: () => BoardView[];
  chatState: ChatState;
  chatRuntime: ReturnType<typeof createChatRuntime>;
  navigation: ReturnType<typeof createAppNavigation>;
  taskCard: ReturnType<typeof createTaskCardController>;
  view: () => string;
  setStrayPage: Setter<string | null>;
  setFileOverlay: (overlay: EntityFileOverlay) => void;
  /** Hides the triage deck behind the shell's return bar before navigating away. */
  suspendTriage?: () => void;
}

export function createEntityNavigation(deps: EntityNavigationDeps) {
  const { boards, chatState, chatRuntime, navigation, taskCard } = deps;

  function openEntityFile(entity: ResolvedEntity): void {
    if (isSafeRasterImage(entity.media_type)) {
      deps.setFileOverlay({ kind: "lightbox", id: entity.id, name: entity.title });
      return;
    }
    const reader = fileReaderKind(entity.media_type, entity.title);
    if (reader !== null) {
      deps.setFileOverlay({ kind: reader, id: entity.id, name: entity.title });
      return;
    }
    if (desktopFiles()) {
      void Promise.resolve(openSpaceFileInDesktop(entity.id, entity.title)).catch(() => {});
      return;
    }
    downloadFileInBrowser(entity.id, entity.title);
  }

  async function openResolvedEntity(entity: ResolvedEntity): Promise<void> {
    switch (entity.kind) {
      case "thread": {
        const containerId = entity.container_id;
        if (containerId === undefined) return;
        if (entity.container_kind === "board") {
          const linkedTask = boards
            .tasks()
            .find((task) => task.thread === entity.id && task.group === containerId);
          if (linkedTask !== undefined) {
            navigation.openTaskCard(
              {
                kind: "board",
                container: containerId,
                task: linkedTask.task,
                thread: entity.id,
              },
              { origin: "other" },
              linkedTask,
              deps.allBoards().find((board) => board.board === containerId) ?? null,
            );
            return;
          }
          if (entity.bound_task_id !== undefined) {
            navigation.openTaskCard(
              {
                kind: "board",
                container: containerId,
                task: entity.bound_task_id,
                thread: entity.id,
              },
              { origin: "other" },
              null,
              deps.allBoards().find((board) => board.board === containerId) ?? null,
            );
            return;
          }
          await navigation.openBoardTarget(containerId, { quiet: true });
          return;
        }
        // Keep the Thread id even when the Group is archived or not loaded in
        // memory: openGroupThreadTarget resolves it through group_show first.
        await navigation.openGroupThreadTarget(containerId, entity.id);
        return;
      }
      case "task": {
        const target: TaskTarget = {
          kind: entity.container_kind === "board" ? "board" : "group",
          container: entity.container_id ?? "",
          task: entity.id,
          thread: entity.thread_id ?? "",
        };
        const snapshot = boards.tasks().find((task) => task.task === entity.id) ?? null;
        const containerBoard =
          deps.allBoards().find((board) => board.board === (entity.container_id ?? "")) ?? null;
        navigation.openTaskCard(target, { origin: "other" }, snapshot, containerBoard);
        return;
      }
      case "group":
        await navigation.openGroupTarget(entity.id, { quiet: true });
        return;
      case "board":
        await navigation.openBoardTarget(entity.id, { quiet: true });
        return;
      case "bot": {
        let bot = chatState.bots.find((known) => known.id === entity.id);
        if (bot === undefined) {
          await chatRuntime.refreshBots();
          bot = chatState.bots.find((known) => known.id === entity.id);
        }
        if (bot !== undefined) await navigation.openBotTarget(bot);
        return;
      }
      case "page": {
        const conversation = chatState.activeGroup?.id ?? chatState.activeChat?.id;
        if (deps.view() === "chats" && conversation !== undefined) {
          requestPageOpen(conversation, entity.id);
        } else {
          deps.setStrayPage(entity.id);
        }
        return;
      }
      case "file":
        openEntityFile(entity);
        return;
    }
  }

  function openEntity(entity: ResolvedEntity): void {
    if (entity.kind !== "file") deps.suspendTriage?.();
    const run = () => {
      try {
        void openResolvedEntity(entity).catch(() => {});
      } catch {
        // A failed open stays quiet; the resolved reference remains readable.
      }
    };
    if (entity.kind !== "file" && taskCard.state() !== null) {
      void taskCard.closeThen(run).catch(() => {});
    } else {
      run();
    }
  }

  return { openEntityFile, openResolvedEntity, openEntity };
}
