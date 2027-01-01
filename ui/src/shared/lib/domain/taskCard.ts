import type { BoardView, TaskView } from "@/shared/api";

// Where a Task lives. A Board Task's container is its Board; a Group Task's
// container is its Group. The Task card and its source jump use this one shape.
export type TaskSourceKind = "board" | "group";

export interface TaskTarget {
  container: string;
  kind: TaskSourceKind;
  task: string;
  thread: string;
}

// How the reader reached a Task card. The origin only decides where closing
// returns and which focus it restores; it never changes the card's own shape.
export type TaskOpenOrigin =
  | "overview"
  | "board"
  | "queue"
  | "sheet"
  | "search"
  | "notification"
  | "deep-link"
  | "action-card"
  | "other";

export interface TaskOpenOptions {
  origin?: TaskOpenOrigin;
  // Replace the current mobile history entry instead of adding one, for a
  // request queue or sheet whose own step the Task card succeeds.
  replaceHistory?: boolean;
  // Whether the Task is hidden by the filter on the list the card opened
  // over. The dialog shows that scope note for related Tasks outside it; the
  // underlying filter itself is left untouched.
  outsideFilter?: (taskId: string) => boolean;
  // Runs after the Task card closes, with the originally triggered Task, so
  // the list can restore its focus where that card now lives.
  onClosed?: (taskId: string) => void;
  initialTitle?: string;
  // A pending native wait card to focus after the Task dialog mounts.
  waitFocus?: {
    id: string;
    kind: "approval" | "credential" | "question" | "control";
  };
  // A Thread Message to reveal inside the opened Task card, for a soft summon
  // or Search deep link that names the exact Message.
  focusMessage?: string | null;
}

export function taskTargetFor(task: TaskView, boards: readonly BoardView[]): TaskTarget {
  return {
    container: task.group,
    kind: boards.some((board) => board.board === task.group) ? "board" : "group",
    task: task.task,
    thread: task.thread,
  };
}
