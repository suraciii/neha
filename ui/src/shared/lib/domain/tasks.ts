import type { Bot, Group, Message, TaskState, TaskView } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";

export const TASK_STATES: TaskState[] = [
  "draft",
  "waiting",
  "ready",
  "claimed",
  "in_progress",
  "blocked",
  "completed",
  "failed",
  "canceled",
];

// A standalone Board reads its Tasks in four working lanes, with canceled work
// folded below them instead of joining the finished work. A lane is a reading
// group only: every Task keeps its own lifecycle state.
export type BoardTaskLane = "todo" | "doing" | "attention" | "done" | "canceled";

// The four lanes a Board lays out, in their wide-screen order.
export const BOARD_TASK_LANES: readonly Exclude<BoardTaskLane, "canceled">[] = [
  "todo",
  "doing",
  "attention",
  "done",
];

export function boardTaskLane(state: TaskState): BoardTaskLane {
  switch (state) {
    case "draft":
    case "waiting":
    case "ready":
      return "todo";
    case "claimed":
    case "in_progress":
      return "doing";
    case "blocked":
    case "failed":
      return "attention";
    case "completed":
      return "done";
    case "canceled":
      return "canceled";
  }
}

// One authoritative state-to-label and tone mapping for every Task surface:
// Thread badges, Board cards, Task dialogs, and the state-history timeline.
// `claimed` and `in_progress` intentionally share one user-facing label.
export type TaskStateTone = "neutral" | "danger" | "success";

const TASK_STATE_LABEL_KEYS: Record<TaskState, MessageKey> = {
  draft: "task.state.draft",
  waiting: "task.state.waiting",
  ready: "task.state.ready",
  claimed: "task.state.claimed",
  in_progress: "task.state.in_progress",
  blocked: "task.state.blocked",
  completed: "task.state.completed",
  failed: "task.state.failed",
  canceled: "task.state.canceled",
};

export function taskStateLabelKey(state: TaskState): MessageKey {
  return TASK_STATE_LABEL_KEYS[state];
}

export function taskStateTone(state: TaskState): TaskStateTone {
  switch (state) {
    case "blocked":
    case "failed":
      return "danger";
    case "completed":
      return "success";
    default:
      return "neutral";
  }
}

// A Task narrowing is browser state only. Tags match any chosen label, and the
// assignee narrows to one named Bot or to the unassigned Tasks; it reads
// `assignee`, never the Bot that happens to be working the Task now.
export interface TaskFilter {
  tags: readonly string[];
  // `null` accepts every assignee; `""` accepts only unassigned Tasks.
  assignee: string | null;
}

export function noTaskFilter(): TaskFilter {
  return { tags: [], assignee: null };
}

export function taskFilterActive(filter: TaskFilter): boolean {
  return filter.tags.length > 0 || filter.assignee !== null;
}

export function taskMatchesFilter(task: TaskView, filter: TaskFilter): boolean {
  return (
    (filter.tags.length === 0 || filter.tags.some((tag) => task.tags.includes(tag))) &&
    (filter.assignee === null ||
      (filter.assignee === "" ? task.assignee === null : task.assignee === filter.assignee))
  );
}

export function taskFilterTags(tasks: readonly TaskView[]): string[] {
  return [...new Set(tasks.flatMap((task) => task.tags))].sort((a, b) => a.localeCompare(b));
}

export function taskFilterAssignees(tasks: readonly TaskView[]): string[] {
  return [...new Set(tasks.flatMap((task) => (task.assignee ? [task.assignee] : [])))];
}

// The prerequisite a Task still waits on; only completion settles one. The
// caller resolves the IDs from the Board's own readable Tasks, and each Task
// keeps its own dependency text when a filter hides another lane.
export function openNeeds(task: TaskView, byTask: ReadonlyMap<string, TaskView>): TaskView[] {
  return task.needs.flatMap((need) => {
    const prerequisite = byTask.get(need);
    return prerequisite !== undefined && prerequisite.state !== "completed" ? [prerequisite] : [];
  });
}

// Prerequisites the reader cannot resolve. A card says "waiting on
// prerequisites" rather than inventing a name for one it cannot read.
export function unknownNeeds(task: TaskView, byTask: ReadonlyMap<string, TaskView>): number {
  return task.needs.filter((need) => !byTask.has(need)).length;
}

export function tasksById(tasks: readonly TaskView[]): Map<string, TaskView> {
  return new Map(tasks.map((task) => [task.task, task]));
}

// The Bot a card names: the one working the Task now, then the assignment; a
// Task with neither is unassigned.
export function taskExecutor(task: Pick<TaskView, "claimed_by" | "assignee">): string | null {
  return task.claimed_by ?? task.assignee;
}

// The priority a card reads at inside its lane. In Backlog (`todo`), active
// Draft discussions sit first so ongoing alignment stays visible, followed by
// Ready work, parked Drafts, and Waiting prerequisites. Needs attention puts
// the reader's own requests first, then a failed run, then the remaining
// blocked work; In progress and Completed keep the caller's order.
export function boardTaskPriority(
  task: Pick<TaskView, "state">,
  requests = 0,
  activeDraft = false,
): number {
  switch (task.state) {
    case "ready":
      return 0;
    case "draft":
      return activeDraft ? -1 : 1;
    case "waiting":
      return 2;
    case "failed":
      return requests > 0 ? 0 : 2;
    case "blocked":
      return requests > 0 ? 0 : 3;
    default:
      return 0;
  }
}

// The stable order cards read in: equal priorities keep the caller's Task
// order, so a refresh never reshuffles cards that did not change rank.
export function sortBoardTasks(
  tasks: readonly TaskView[],
  requestsOf: (task: TaskView) => number = () => 0,
  activeDraftOf: (task: TaskView) => boolean = () => false,
): TaskView[] {
  return tasks
    .map((task, index) => ({
      task,
      index,
      priority: boardTaskPriority(task, requestsOf(task), activeDraftOf(task)),
    }))
    .sort((left, right) => left.priority - right.priority || left.index - right.index)
    .map((entry) => entry.task);
}

export function taskDisplayTitle(
  task: Pick<TaskView, "title" | "root_message" | "thread">,
  titles: Record<string, string> = {},
  fallback = "",
): string {
  const explicit = task.title?.trim();
  if (explicit) return explicit;
  const preview = titles[task.root_message]?.trim() || titles[task.thread]?.trim();
  return preview || fallback;
}

export function taskTitle(task: TaskView, titles: Record<string, string> = {}): string {
  return taskDisplayTitle(task, titles, task.task);
}

export function taskTags(input: string): string[] {
  return [
    ...new Set(
      input
        .split(",")
        .map((tag) => tag.trim())
        .filter((tag) => tag !== ""),
    ),
  ];
}

export function assignableBots(group: Group, bots: Bot[]): Bot[] {
  const available = new Set(bots.map((bot) => bot.id));
  return group.members.flatMap((member) =>
    member.member.kind === "bot" && member.role === "post" && available.has(member.member.id)
      ? bots.filter((bot) => bot.id === member.member.id)
      : [],
  );
}

export type PlainGroupReadyPlan =
  | { kind: "ready" }
  | { kind: "assign_sole"; botId: string }
  | { kind: "pick_assignee" }
  | { kind: "no_assignee" };

// Decides what moving a Task to `ready` needs in a plain Group (one without a
// Board claimant pool): assigned Tasks or Board-backed containers move straight
// to `ready`, a single-Bot plain Group auto-assigns that Bot, a multi-Bot plain
// Group opens the assignee picker, and a zero-Bot plain Group reports
// `no_assignee`.
export function planPlainGroupReady(
  group: Group | null | undefined,
  task: Pick<TaskView, "assignee">,
  bots: Bot[],
): PlainGroupReadyPlan {
  if (!group || group.board_id || task.assignee) return { kind: "ready" };
  const candidates = assignableBots(group, bots);
  if (candidates.length === 0) return { kind: "no_assignee" };
  if (candidates.length === 1 && candidates[0]) {
    return { kind: "assign_sole", botId: candidates[0].id };
  }
  return { kind: "pick_assignee" };
}

export function taskResultId(result: unknown, field: "task" | "message"): string | null {
  if (typeof result === "string") return field === "task" ? result : null;
  if (result === null || typeof result !== "object") return null;
  const value = (result as Record<string, unknown>)[field];
  return typeof value === "string" ? value : null;
}

// Strips control characters and @mention tokens from a Message line and clips
// safely by Unicode code points so derived titles always pass Rust's
// `validate_task_title` rules (no control chars, no bare "@..." handle).
export function cleanTaskTitleText(raw: string): string {
  for (const rawLine of raw.split("\n")) {
    const stripped = rawLine
      .replace(/\p{Cc}+/gu, " ")
      .replace(/(?:^|\s)@\S*/g, " ")
      .replace(/\s+/g, " ")
      .trim();
    if (stripped === "") continue;
    const clipped = [...stripped].slice(0, 80).join("").trim();
    if (clipped === "" || (clipped.startsWith("@") && !/\s/.test(clipped))) continue;
    return clipped;
  }
  return "";
}

// Infers a readable short title for a Group Thread being attached as a Task:
// root message first, then early User replies when the root was only an
// @mention or blank attachment, and finally the attachment fallback if files exist.
export function inferThreadTaskTitle(
  root: Pick<Message, "text" | "file" | "files"> | undefined,
  threadMessages: readonly Pick<Message, "author" | "text" | "file" | "files">[] = [],
  attachmentFallback = "",
): string {
  if (root) {
    const fromRoot = cleanTaskTitleText(root.text);
    if (fromRoot !== "") return fromRoot;
  }
  for (const reply of threadMessages) {
    if (reply.author.kind !== "user") continue;
    const fromReply = cleanTaskTitleText(reply.text);
    if (fromReply !== "") return fromReply;
  }
  const hasFiles =
    (root !== undefined && ((root.files?.length ?? 0) > 0 || Boolean(root.file))) ||
    threadMessages.some((message) => (message.files?.length ?? 0) > 0 || Boolean(message.file));
  return hasFiles ? attachmentFallback : "";
}
