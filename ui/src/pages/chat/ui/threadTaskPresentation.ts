import type { TaskState, TaskView } from "@/shared/api";
import { type Locale, locale, type MessageKey } from "@/shared/i18n";
import type { TaskLiveInfo, TaskPermissions } from "@/shared/lib/domain";
import { isLiveInfoNotRunning, taskStalledAge, taskStateLabelKey } from "@/shared/lib/domain";
import type { IconName } from "@/shared/ui/Icon";
import { type TaskMenuShortcut, taskMenuShortcut } from "@/widgets/task-lanes";

export type ThreadTaskPlacement = "rootMeta" | "head" | "notice" | "fallback";
export type ThreadTaskTone = "normal" | "danger" | "quiet";
export type ThreadTaskAction = "continue";
export type ThreadTaskActionTone = "primary" | "quiet";

export interface ThreadTaskPresentation {
  placement: ThreadTaskPlacement;
  labelKey: MessageKey;
  state: TaskState;
  icon?: IconName;
  reason?: string;
  age?: string;
  shortcut?: TaskMenuShortcut;
  action?: ThreadTaskAction;
  actionTone?: ThreadTaskActionTone;
  tone: ThreadTaskTone;
}

export interface ThreadTaskPresentationInput {
  task: TaskView | null;
  // Trustworthy same-Thread work: the bound Task's active Run, the Thread's
  // working status, or a coding conversation running in this Thread.
  working: boolean;
  mobile: boolean;
  rootCollapsible: boolean;
  permissions: TaskPermissions | null;
  live?: TaskLiveInfo | null;
  now?: number;
  language?: Locale;
}

// One derived status for a Thread's bound Task: where it belongs (the root's
// meta line, the desktop head, a conditional notice row, or the phone
// no-root fallback), what it says, whether it carries a reason, and the one
// direct action the conditional row may offer. A Thread with no bound Task
// returns null so the original Thread status logic stays untouched.
export function threadTaskPresentation(
  input: ThreadTaskPresentationInput,
): ThreadTaskPresentation | null {
  const task = input.task;
  if (task === null) return null;
  const state = task.state;
  const active = state === "claimed" || state === "in_progress";
  const working = active && input.working;
  const live = input.live ?? null;
  const now = input.now ?? Date.now();
  const language = input.language ?? locale();
  const reason =
    state === "blocked" || state === "failed" ? task.state_reason?.trim() || undefined : undefined;
  let notice = state === "blocked" || state === "failed" || state === "draft" || state === "paused";
  let labelKey: MessageKey;
  let icon: IconName | undefined;
  let tone: ThreadTaskTone = "normal";
  let age: string | undefined;
  let action: ThreadTaskAction | undefined;
  let actionTone: ThreadTaskActionTone | undefined;
  const liveNotice =
    state === "in_progress" &&
    !working &&
    live !== null &&
    (live.activity === "failed" ||
      (live.activity === "idle" && isLiveInfoNotRunning(task, live, now)));
  if (liveNotice && live !== null) {
    notice = true;
    if (live.activity === "failed") {
      labelKey = "boards.task.failed";
      icon = "alert";
      tone = "danger";
      actionTone = "primary";
    } else {
      const relative = taskStalledAge(live.lastActivity, now, language);
      labelKey = relative ? "boards.task.notRunningAt" : "boards.task.notRunning";
      if (relative) age = relative;
      icon = "clock";
      tone = "normal";
      actionTone = "quiet";
    }
    action = "continue";
  } else if (working) {
    // Borrow the live activity word without renaming the persisted state.
    labelKey = "group.directory.working";
    icon = "play";
  } else {
    labelKey = taskStateLabelKey(state);
    switch (state) {
      case "completed":
        icon = "check";
        tone = "quiet";
        break;
      case "canceled":
        tone = "quiet";
        break;
      case "blocked":
      case "failed":
        icon = "alert";
        tone = "danger";
        break;
      case "waiting":
        icon = "clock";
        break;
      case "paused":
        icon = "pause";
        break;
      case "draft":
      case "ready":
      case "claimed":
      case "in_progress":
        break;
    }
  }
  const placement: ThreadTaskPlacement = notice
    ? "notice"
    : input.mobile
      ? input.rootCollapsible
        ? "rootMeta"
        : "fallback"
      : "head";
  const shortcut = taskMenuShortcut(input.permissions, state) ?? undefined;
  return {
    placement,
    labelKey,
    state,
    ...(icon === undefined ? {} : { icon }),
    ...(reason === undefined ? {} : { reason }),
    ...(age === undefined ? {} : { age }),
    ...(shortcut === undefined ? {} : { shortcut }),
    ...(action === undefined ? {} : { action }),
    ...(actionTone === undefined ? {} : { actionTone }),
    tone,
  };
}
