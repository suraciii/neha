// The one Task card controller: which Task the shell shows above the current
// surface, the phone history step that step Back closes, and the focus the
// source list takes back. TaskDialog owns the card's contents and its own
// related-Task trail; this module owns the root layer and the history step.
import { type Accessor, createEffect, createSignal, onCleanup, untrack } from "solid-js";
import type { BoardView, TaskView } from "@/shared/api";
import type { TaskOpenOptions, TaskOpenOrigin, TaskTarget } from "@/shared/lib/domain";
import { createHistoryDialog } from "@/shared/lib/navigation";
import type { Screen } from "./route";

export interface TaskCardState {
  target: TaskTarget;
  // The snapshot of the clicked card, for the dialog's first paint only.
  initialTask: TaskView | null;
  initialTitle: string | null;
  // The Board the card was opened from when the Board list read failed; the
  // dialog can still name and check the Board it already read.
  containerBoard: BoardView | null;
  origin: TaskOpenOrigin;
  // The Task whose card was clicked, so closing focuses where it now lives.
  triggerTaskId: string;
  options: TaskOpenOptions;
}

export interface OpenTaskCardSnapshot {
  task?: TaskView | null;
  board?: BoardView | null;
}

export interface TaskCardController {
  state: Accessor<TaskCardState | null>;
  // Opens the root card above the current surface without changing the view,
  // Board, or active Chat. Calling it again while the card is open replaces
  // the root state, which remounts the keyed dialog with the new target; the
  // phone history step stays the same.
  open: (target: TaskTarget, options?: TaskOpenOptions, snapshot?: OpenTaskCardSnapshot) => void;
  // The dialog's Close, Escape, backdrop, or a root system Back.
  close: () => void;
  // Closes the card before a navigation the user chose from inside it, then
  // runs the action once the card (and its phone history step) has left.
  closeThen: <T>(action: () => T) => Promise<Awaited<T>>;
  // Clears the card and its history marker immediately, for a session end,
  // sign-out, space switch, or route reset. Never runs focus restoration.
  reset: () => void;
  // TaskDialog registers the handler that consumes a system Back inside the
  // card (menu, page layer, edit form, or related-Task trail).
  registerBack: (handler: (() => boolean) | null) => void;
  isOpen: () => boolean;
}

export interface TaskCardControllerDeps {
  isMobile: () => boolean;
  screen: () => Screen;
  noteNavigation: () => void;
}

export function screenKey(screen: Screen): string {
  return [
    screen.chat ?? "",
    screen.view,
    screen.pluginsTab ?? "",
    screen.settings ? "1" : "0",
    screen.search ? "1" : "0",
    screen.section ?? "",
    screen.bot ?? "",
    screen.board ?? "",
  ].join("\u0000");
}

export function createTaskCardController(deps: TaskCardControllerDeps): TaskCardController {
  const [state, setState] = createSignal<TaskCardState | null>(null);
  let backHandler: (() => boolean) | null = null;
  let afterClosed: Array<() => void> = [];
  // A Close restores the source list's focus; a navigation close leaves the
  // source behind for the screen it opens.
  let closeMode: "restore" | "navigation" = "restore";
  let openedKey = "";
  let disposed = false;

  const dialog = createHistoryDialog({
    isMobile: deps.isMobile,
    key: "TaskCard",
    onBack: () => {
      const handler = backHandler;
      return handler?.() ?? false;
    },
    onClose: () => finalize(),
    onStaleStep: () => untrack(state) === null,
  });

  function runQueued(): void {
    if (afterClosed.length === 0) return;
    const actions = afterClosed;
    afterClosed = [];
    for (const action of actions) queueMicrotask(action);
  }

  function finalize(): void {
    if (disposed) {
      afterClosed = [];
      backHandler = null;
      return;
    }
    const mode = closeMode;
    closeMode = "restore";
    const current = untrack(state);
    backHandler = null;
    if (current === null) {
      runQueued();
      return;
    }
    setState(null);
    deps.noteNavigation();
    if (mode === "restore") current.options.onClosed?.(current.triggerTaskId);
    runQueued();
  }

  function closeForBaseChange(): void {
    const current = untrack(state);
    if (current === null) return;
    closeMode = "navigation";
    backHandler = null;
    dialog.leave();
    setState(null);
    deps.noteNavigation();
    runQueued();
  }

  function open(
    target: TaskTarget,
    options: TaskOpenOptions = {},
    snapshot: OpenTaskCardSnapshot = {},
  ): void {
    if (disposed) return;
    const wasOpen = untrack(state) !== null;
    const next: TaskCardState = {
      target: { ...target },
      initialTask: snapshot.task ?? null,
      initialTitle: options.initialTitle ?? null,
      containerBoard: snapshot.board ?? null,
      origin: options.origin ?? "other",
      triggerTaskId: target.task,
      options: { ...options },
    };
    openedKey = untrack(() => screenKey(deps.screen()));
    if (!wasOpen) {
      closeMode = "restore";
      dialog.show({ replace: options.replaceHistory === true });
    }
    setState(next);
    deps.noteNavigation();
  }

  function close(): void {
    if (untrack(state) === null) return;
    closeMode = "restore";
    dialog.close();
  }

  function closeThen<T>(action: () => T): Promise<Awaited<T>> {
    return new Promise<Awaited<T>>((resolve, reject) => {
      const run = () => {
        try {
          Promise.resolve(action() as T | PromiseLike<T>).then(
            (value) => resolve(value as Awaited<T>),
            reject,
          );
        } catch (reason) {
          reject(reason);
        }
      };
      if (disposed) {
        run();
        return;
      }
      const current = untrack(state);
      if (current === null && !untrack(() => dialog.open())) {
        queueMicrotask(run);
        return;
      }
      afterClosed.push(run);
      if (current === null) return;
      closeMode = "navigation";
      dialog.close();
    });
  }

  function reset(): void {
    closeMode = "navigation";
    afterClosed = [];
    backHandler = null;
    dialog.leave();
    if (untrack(state) !== null) {
      setState(null);
      deps.noteNavigation();
    }
  }

  function registerBack(handler: (() => boolean) | null): void {
    backHandler = typeof handler === "function" ? handler : null;
  }

  // A view, Board, Chat, Settings, or Search move replaces the surface under
  // the card. The card closes before that surface comes forward instead of
  // lingering over it with stale contents.
  createEffect(
    () => screenKey(deps.screen()),
    (key) => {
      if (untrack(state) === null) {
        openedKey = key;
        return;
      }
      if (key === openedKey) return;
      closeForBaseChange();
    },
  );

  onCleanup(() => {
    disposed = true;
    backHandler = null;
    afterClosed = [];
  });

  return {
    state,
    open,
    close,
    closeThen,
    reset,
    registerBack,
    isOpen: () => state() !== null,
  };
}
