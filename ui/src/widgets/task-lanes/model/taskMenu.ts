import type { TaskState, TaskView } from "@/shared/api";
import type { TaskPermissions, TaskSourceKind } from "@/shared/lib/domain";

// The source jump a Task surface offers beside the Task itself: its Board or
// its Group Thread. It is optional because a Board's own lanes already show
// the Task in its source.
export interface TaskMenuSource {
  kind: TaskSourceKind;
  onOpen: (task: TaskView) => void;
}

// The one direct action a conditional row offers beside the Task status. It is
// derived from the same permissions as the menu so the row and the menu can
// never disagree about whether Retry or Start is available.
export type TaskMenuShortcut = "retry" | "start";

export type TaskMenuActionId =
  | "copyLink"
  | "complete"
  | "set-ready"
  | "retry"
  | "reopen"
  | "stop"
  | "open"
  | "source"
  | "edit"
  | "history"
  | "coding"
  | "archive"
  | "unarchive"
  | "cancel";

export interface TaskMenuActionInput {
  permissions: TaskPermissions | null;
  state: TaskState;
  canOpen: boolean;
  canEdit: boolean;
  hasSource: boolean;
  // The Task is readable, so its state history is available even to a read-only
  // or archived reader and before any history read has happened.
  canReadHistory?: boolean;
  // A readable coding conversation exists for this Task's Thread.
  hasCoding?: boolean;
}

export interface TaskMenuGroups {
  // State and execution commands: Complete, Start, Retry/Reopen, Stop.
  primary: TaskMenuActionId[];
  // Navigation and context: Open, Source, Edit, History, Coding, host extras.
  secondary: TaskMenuActionId[];
  // Irreversible actions, behind their own separator.
  danger: TaskMenuActionId[];
}

export function taskMenuShortcut(
  permissions: TaskPermissions | null,
  state: TaskState,
): TaskMenuShortcut | null {
  if (permissions === null) return null;
  if (state === "failed" && permissions.canReopen) return "retry";
  if ((state === "draft" || state === "paused") && permissions.canSetState) return "start";
  return null;
}

// One ordered, permission-gated menu definition shared by the Thread menu,
// Board card menu, Task dialog, and the conditional Task row's direct action.
// `canSetState` only adds Start while the Task is a Draft or Paused; it no
// longer counts a Move-to-Draft entry (D3). History follows Task readability,
// not whether a read has succeeded or whether the reader may write.
export function taskMenuGroups(input: TaskMenuActionInput): TaskMenuGroups {
  // Copy link is always the first item for a readable Thread/Task, regardless
  // of write permission or binding state.
  const primary: TaskMenuActionId[] = ["copyLink"];
  const secondary: TaskMenuActionId[] = [];
  const danger: TaskMenuActionId[] = [];
  if (input.canOpen) secondary.push("open");
  if (input.hasSource) secondary.push("source");
  const permissions = input.permissions;
  if (permissions !== null) {
    if (permissions.canComplete) primary.push("complete");
    if (permissions.canSetState && (input.state === "draft" || input.state === "paused")) {
      primary.push("set-ready");
    }
    if (permissions.canReopen) {
      if (input.state === "failed") primary.push("retry");
      else if (input.state === "completed") primary.push("reopen");
    }
    if (permissions.canStop) primary.push("stop");
    if (input.canEdit && permissions.canManageTask) secondary.push("edit");
    if (permissions.canArchive) secondary.push("archive");
    if (permissions.canUnarchive) secondary.push("unarchive");
  }
  if (input.canReadHistory === true) secondary.push("history");
  if (input.hasCoding === true) secondary.push("coding");
  if (permissions?.canCancel === true) danger.push("cancel");
  return { primary, secondary, danger };
}

export function taskMenuVisibleActions(input: TaskMenuActionInput): TaskMenuActionId[] {
  const groups = taskMenuGroups(input);
  return [...groups.primary, ...groups.secondary, ...groups.danger];
}

// How many meaningful actions a Task menu would hold. Derived from the exact
// visible items so a menu trigger never opens an empty or phantom-action panel.
export function taskMenuActionCount(input: TaskMenuActionInput): number {
  return taskMenuVisibleActions(input).length;
}
