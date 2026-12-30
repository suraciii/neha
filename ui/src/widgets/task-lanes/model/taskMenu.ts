import type { TaskView } from "@/shared/api";
import type { TaskPermissions, TaskSourceKind } from "@/shared/lib/domain";

// The source jump a Task surface offers beside the Task itself: its Board or
// its Group Thread. It is optional because a Board's own lanes already show
// the Task in its source.
export interface TaskMenuSource {
  kind: TaskSourceKind;
  onOpen: (task: TaskView) => void;
}

export interface TaskMenuActionInput {
  permissions: TaskPermissions | null;
  canOpen: boolean;
  canEdit: boolean;
  hasSource: boolean;
}

// How many meaningful actions a Task menu would hold. A right-click stays with
// the native menu when a menu cannot beat the visible card's own click; the
// `...` trigger stays hidden for the same reason.
export function taskMenuActionCount(input: TaskMenuActionInput): number {
  let count = (input.canOpen ? 1 : 0) + (input.hasSource ? 1 : 0);
  const permissions = input.permissions;
  if (permissions === null) return count;
  if (input.canEdit && permissions.canManageTask) count += 1;
  if (permissions.canSetState) count += 1;
  if (permissions.canComplete) count += 1;
  if (permissions.canStop) count += 1;
  if (permissions.canReopen) count += 1;
  if (permissions.canCancel) count += 1;
  return count;
}
