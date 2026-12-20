import type { Account, BoardView, Commands, Group, TaskView, ThreadSummary } from "@/shared/api";
import { canPostBoard } from "@/shared/lib/domain";
import { plainPreview } from "@/shared/lib/format";

// One page of `task_list` holds at most this many Tasks; 500 is the Space's
// own default and ceiling. The overview reads every page with `after_task`.
export const TASK_PAGE_LIMIT = 500;

// A runaway record must not keep the overview reading forever. Reaching the
// cap stops the loop and the view says it is showing only the loaded Tasks.
export const MAX_TASK_PAGES = 100;

export interface TaskPage {
  tasks: TaskView[];
  // False when the page cap or a repeated cursor stopped the read before the
  // record named its last page; the caller then shows only what it loaded.
  complete: boolean;
}

// Read every readable Task the Space lists, page by page. Keyset pagination
// uses the last Task id as the next cursor; a short page, or an empty page
// after a full one, ends the read. Repeated identities are dropped and a
// cursor that stops moving ends the loop instead of spinning.
export async function loadEveryTask(
  commands: Pick<Commands, "command">,
  limit = TASK_PAGE_LIMIT,
  maxPages = MAX_TASK_PAGES,
): Promise<TaskPage> {
  const tasks: TaskView[] = [];
  const seen = new Set<string>();
  let after: string | undefined;
  let complete = false;
  for (let page = 0; page < maxPages; page += 1) {
    const answer = await commands.command("task_list", {
      limit,
      ...(after === undefined ? {} : { after_task: after }),
    });
    const rows = Array.isArray(answer) ? answer : [];
    let added = 0;
    for (const task of rows) {
      if (seen.has(task.task)) continue;
      seen.add(task.task);
      tasks.push(task);
      added += 1;
    }
    if (rows.length < limit) {
      complete = true;
      break;
    }
    const next = rows.at(-1)?.task;
    if (next === undefined || next === after || added === 0) break;
    after = next;
  }
  return { tasks, complete };
}

// The previews one container's Thread list gives: Thread id to its plain
// first line. An unreadable title simply stays absent, so the card keeps the
// neutral name instead of guessing.
export function taskTitlesFromThreads(summaries: readonly ThreadSummary[]): Record<string, string> {
  const titles: Record<string, string> = {};
  for (const summary of summaries) {
    const preview = plainPreview(summary.thread.preview);
    if (preview.trim() !== "") titles[summary.thread.id] = preview;
  }
  return titles;
}

export interface AllTasksSource {
  icon: "kanban" | "users";
  label: string;
}

// Which readable container names a Task, and how: a Board (kanban) or a Group
// (users). A Board wins when both lists name the same id; an id neither list
// knows returns nothing rather than guessing at a source.
export function taskSource(
  task: Pick<TaskView, "group">,
  boards: readonly BoardView[],
  archivedBoards: readonly BoardView[],
  groups: readonly Group[],
): AllTasksSource | null {
  const board =
    boards.find((known) => known.board === task.group) ??
    archivedBoards.find((known) => known.board === task.group);
  if (board !== undefined) return { icon: "kanban", label: board.name };
  const group = groups.find((known) => known.id === task.group);
  if (group !== undefined) return { icon: "users", label: group.name };
  return null;
}

// The Boards an overview create may target: active, standalone, and one the
// Account may post to. A Group task never targets the Group's attached Board.
export function overviewTargetBoards(boards: readonly BoardView[], account: Account): BoardView[] {
  return boards.filter(
    (board) =>
      board.standalone !== false && board.archived !== true && canPostBoard(board, account),
  );
}

// The Boards the scope menu lists: every active, readable Board. The caller
// passes the readable Boards it holds; archived and legacy attached Boards
// stay out of the switch list.
export function scopeBoards(boards: readonly BoardView[]): BoardView[] {
  return boards.filter((board) => board.standalone !== false && board.archived !== true);
}

// How many other unfinished Tasks in the same container wait on each Task.
// A completed or canceled dependent no longer waits, and a prerequisite this
// list cannot resolve in the same container is not counted by guesswork.
export function dependentCounts(tasks: readonly TaskView[]): Record<string, number> {
  const byTask = new Map(tasks.map((task) => [task.task, task]));
  const counts: Record<string, number> = {};
  for (const task of tasks) {
    if (task.state === "completed" || task.state === "canceled") continue;
    for (const need of task.needs) {
      const prerequisite = byTask.get(need);
      if (prerequisite === undefined || prerequisite.group !== task.group) continue;
      counts[need] = (counts[need] ?? 0) + 1;
    }
  }
  return counts;
}
