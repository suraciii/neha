import type {
  ChatStatus,
  PlanEntry,
  PlanState,
  TaskState,
  WorkPlan,
  WorkPlanSummary,
} from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { taskStalledAge } from "@/shared/lib/domain";

export type { PlanEntry, PlanState, WorkPlan, WorkPlanSummary } from "@/shared/api";

export type WorkProgressSurfaceKind = "chat" | "thread" | "task";

export type WorkProgressState =
  | "done"
  | "run"
  | "pending"
  | "blocked"
  | "paused"
  | "idle"
  | "failed"
  | "waiting"
  | "cancel"
  | "held";

export interface WorkProgressCount {
  done: number;
  total: number;
}

export interface WorkProgressUpdate {
  id: string;
  seq: string;
  at: string;
  chat: string;
  thread: string | null;
  run: string | null;
  authorId: string | null;
  entries: PlanEntry[];
  previousEntries: PlanEntry[] | null;
  previousDone: number | null;
  previousTotal: number | null;
  changed: PlanEntry[];
  finishedCount: number | null;
  noteOnly: boolean;
  removedCount: number;
}

export interface WorkProgressReadToken {
  chat: string;
  thread: string | null;
  word: number;
  read: number;
}

export interface WorkProgressSnapshot {
  plan?: WorkPlan | null;
  summary?: WorkPlanSummary | null;
}

export function workPlanSurfaceKey(chat: string, thread?: string | null): string {
  return thread ? `${chat}\u0000${thread}` : chat;
}

export function clonePlanEntry(entry: PlanEntry): PlanEntry {
  return {
    title: entry.title,
    state: entry.state,
    ...(entry.note !== undefined && entry.note !== "" ? { note: entry.note } : {}),
  };
}

export function clonePlanEntries(entries: readonly PlanEntry[]): PlanEntry[] {
  return entries.map(clonePlanEntry);
}

export function cloneWorkPlan(plan: WorkPlan): WorkPlan {
  return {
    entries: clonePlanEntries(plan.entries),
    updated_at: plan.updated_at,
    ...(plan.updated_by !== undefined ? { updated_by: plan.updated_by } : {}),
  };
}

export function workPlanSummaryFromEntries(
  entries: readonly PlanEntry[],
  updatedAt: string,
): WorkPlanSummary {
  let done = 0;
  let doing = 0;
  let currentTitle: string | undefined;
  let nextTitle: string | undefined;
  for (const entry of entries) {
    if (entry.state === "done") done += 1;
    else if (entry.state === "doing") {
      doing += 1;
      if (currentTitle === undefined) currentTitle = entry.title;
    } else if (nextTitle === undefined) {
      nextTitle = entry.title;
    }
  }
  return {
    done,
    total: entries.length,
    doing_count: doing,
    ...(currentTitle !== undefined ? { current_title: currentTitle } : {}),
    ...(nextTitle !== undefined ? { next_title: nextTitle } : {}),
    updated_at: updatedAt,
  };
}

export function workPlanSummaryFromPlan(plan: WorkPlan): WorkPlanSummary {
  return workPlanSummaryFromEntries(plan.entries, plan.updated_at);
}

export function workPlanCount(summary: Pick<WorkPlanSummary, "done" | "total">): WorkProgressCount {
  return { done: summary.done, total: summary.total };
}

export function compareWorkPlanTimestamps(left: string, right: string): number {
  const a = Date.parse(left);
  const b = Date.parse(right);
  if (!Number.isNaN(a) && !Number.isNaN(b) && a !== b) return a < b ? -1 : 1;
  return left < right ? -1 : left > right ? 1 : 0;
}

export function isTerminalTaskState(state: TaskState | null | undefined): boolean {
  return state === "completed" || state === "failed" || state === "canceled";
}

export function workProgressStateOf(input: {
  surface: WorkProgressSurfaceKind;
  chatStatus?: ChatStatus | null;
  taskState?: TaskState | null;
  archived?: boolean;
  activeRun?: boolean;
  waitingOn?: number;
}): WorkProgressState {
  if (input.taskState !== undefined && input.taskState !== null) {
    switch (input.taskState) {
      case "completed":
        return "done";
      case "canceled":
        return "cancel";
      case "failed":
        return "failed";
      case "blocked":
        return "blocked";
      case "paused":
        return "paused";
      case "waiting":
        return "waiting";
      default:
        break;
    }
    if (input.archived === true) return "idle";
    if (input.activeRun === true || input.chatStatus === "working") return "run";
    if (input.chatStatus === "waiting") return "paused";
    if (input.chatStatus === "failed") return "failed";
    if (input.chatStatus === "idle") return "idle";
    return "idle";
  }
  if (input.archived === true) return "idle";
  switch (input.chatStatus) {
    case "working":
      return "run";
    case "waiting":
      return (input.waitingOn ?? 0) > 0 ? "waiting" : "paused";
    case "failed":
      return "failed";
    default:
      return (input.waitingOn ?? 0) > 0 ? "waiting" : "idle";
  }
}

export function isTerminalWorkProgressState(state: WorkProgressState): boolean {
  return state === "done" || state === "cancel" || state === "failed";
}

// Whether an entry-level surface (L1 dock bar, Board row, message Task card)
// shows progress. TaskDialog uses its own rule: any non-empty list stays as
// the archive/record, including a one-step list and a terminal Task.
export function workProgressEntryVisible(input: {
  summary: WorkPlanSummary | null | undefined;
  state: WorkProgressState;
  terminal?: boolean;
  waitingOn?: number;
}): boolean {
  const summary = input.summary;
  if (!summary || summary.total < 2) return false;
  if (input.terminal === true) return false;
  if (input.state === "done" || input.state === "cancel") return false;
  if (input.state === "failed") return true;
  if (input.state === "run" || input.state === "blocked" || input.state === "paused") return true;
  if (input.state === "waiting") return true;
  if (summary.done >= summary.total && (input.waitingOn ?? 0) === 0) return false;
  return true;
}

export function workProgressStepState(
  entry: PlanEntry,
  state: WorkProgressState,
): "done" | "pending" | "doing" | "blocked" | "paused" | "idle" | "failed" | "waiting" | "held" {
  if (entry.state === "done") return "done";
  if (entry.state === "pending") return "pending";
  if (state === "cancel") return "held";
  if (state === "done") return "held";
  if (state === "run") return "doing";
  return state;
}

export function workProgressStateLabelKey(
  state: WorkProgressState | ReturnType<typeof workProgressStepState>,
): MessageKey {
  switch (state) {
    case "done":
      return "workProgress.done";
    case "run":
    case "doing":
      return "workProgress.inProgress";
    case "pending":
      return "workProgress.notStarted";
    case "blocked":
      return "workProgress.blocked";
    case "paused":
      return "workProgress.paused";
    case "idle":
      return "workProgress.lastRecorded";
    case "failed":
      return "workProgress.failed";
    case "waiting":
      return "workProgress.waiting";
    case "cancel":
      return "workProgress.canceled";
    case "held":
      return "workProgress.unfinished";
  }
}

export function workProgressStateLabel(
  state: WorkProgressState | ReturnType<typeof workProgressStepState>,
): string {
  return t(workProgressStateLabelKey(state));
}

export function workProgressAge(updatedAt: string | null | undefined, now = Date.now()): string {
  if (!updatedAt) return "";
  const at = Date.parse(updatedAt);
  if (!Number.isFinite(at)) return "";
  if (Math.max(0, now - at) < 60_000) return t("workProgress.justNow");
  return taskStalledAge(updatedAt, now, locale());
}

export function workProgressRemainingText(
  summary: WorkPlanSummary,
  state: WorkProgressState,
): string {
  const remaining = Math.max(0, summary.total - summary.done);
  if (remaining === 0) return t("workProgress.allDone");
  if (remaining === 1 && state === "run") return t("workProgress.lastStep");
  return remaining === 1
    ? t("workProgress.stepsLeftOne", { count: remaining })
    : t("workProgress.stepsLeft", { count: remaining });
}

export interface WorkProgressBriefs {
  long: string;
  short: string;
  minimal: string;
}

export function workProgressBriefs(input: {
  summary: WorkPlanSummary;
  state: WorkProgressState;
  waitingOn?: number;
  waitingTitle?: string | null;
  now?: number;
}): WorkProgressBriefs {
  const { summary, state } = input;
  const now = input.now ?? Date.now();
  const age = workProgressAge(summary.updated_at, now);
  const current = summary.current_title?.trim() ?? "";
  const next = summary.next_title?.trim() ?? "";
  const doing = Math.max(summary.doing_count, current !== "" ? 1 : 0);
  const minimal =
    state === "run" && doing > 1
      ? t("workProgress.inProgressCount", { count: doing })
      : workProgressBriefFor(input, current, next, age, false);
  return {
    long: workProgressBriefFor(input, current, next, age, false),
    short: workProgressBriefFor(input, current, next, age, true),
    minimal,
  };
}

function workProgressBriefFor(
  input: {
    summary: WorkPlanSummary;
    state: WorkProgressState;
    waitingOn?: number;
    waitingTitle?: string | null;
    now?: number;
  },
  current: string,
  next: string,
  age: string,
  short: boolean,
): string {
  const { summary, state } = input;
  const doing = Math.max(summary.doing_count, current !== "" ? 1 : 0);
  switch (state) {
    case "run":
      if (doing > 1 && current !== "") {
        const count = locale() === "zh-CN" ? doing : doing - 1;
        return short
          ? t("workProgress.workingOnManyShort", { title: current, count })
          : t("workProgress.workingOnMany", { title: current, count });
      }
      if (current !== "") {
        return short
          ? t("workProgress.workingOnShort", { title: current })
          : t("workProgress.workingOn", { title: current });
      }
      if (doing > 1) return t("workProgress.inProgressCount", { count: doing });
      if (next !== "") return t("workProgress.nextUp", { title: next });
      return t("workProgress.inProgress");
    case "waiting": {
      const waitingOn = input.waitingOn ?? 0;
      const waitingTitle = input.waitingTitle?.trim() ?? "";
      if (waitingOn > 0) {
        if (waitingTitle !== "") {
          return waitingOn === 1
            ? t("workProgress.waitingOnNamedOne", { count: waitingOn, title: waitingTitle })
            : t("workProgress.waitingOnNamed", { count: waitingOn, title: waitingTitle });
        }
        return waitingOn === 1
          ? t("workProgress.waitingOnOne", { count: waitingOn })
          : t("workProgress.waitingOn", { count: waitingOn });
      }
      return t("workProgress.waiting");
    }
    case "blocked":
      return current !== ""
        ? t("workProgress.blockedAt", { title: current })
        : t("workProgress.blocked");
    case "paused":
      return current !== ""
        ? t("workProgress.pausedAt", { title: current })
        : t("workProgress.paused");
    case "failed":
      return current !== ""
        ? t("workProgress.failedAt", { title: current })
        : t("workProgress.failed");
    case "idle":
      return age !== ""
        ? t("workProgress.lastRecord", { time: age })
        : t("workProgress.lastRecorded");
    case "done":
      return t("workProgress.allDone");
    case "cancel":
      return t("workProgress.canceled");
    case "pending":
    default:
      return next !== "" ? t("workProgress.nextUp", { title: next }) : t("workProgress.notStarted");
  }
}

export function workProgressDockAria(input: {
  summary: WorkPlanSummary;
  state: WorkProgressState;
  briefs: WorkProgressBriefs;
}): string {
  const remaining = workProgressRemainingText(input.summary, input.state);
  return t("workProgress.ariaDock", {
    title: t("workProgress.title"),
    done: input.summary.done,
    total: input.summary.total,
    brief: input.briefs.long,
    remaining,
  });
}

export function workProgressPanelAria(summary: WorkPlanSummary): string {
  return t("workProgress.ariaPanel", {
    title: t("workProgress.title"),
    done: summary.done,
    total: summary.total,
  });
}

export interface WorkPlanDelta {
  changed: PlanEntry[];
  finishedCount: number | null;
  noteOnly: boolean;
  removedCount: number;
}

function uniqueTitles(entries: readonly PlanEntry[]): boolean {
  const seen = new Set<string>();
  for (const entry of entries) {
    if (seen.has(entry.title)) return false;
    seen.add(entry.title);
  }
  return true;
}

function sameTitles(previous: readonly PlanEntry[], current: readonly PlanEntry[]): boolean {
  if (previous.length !== current.length) return false;
  for (let index = 0; index < previous.length; index += 1) {
    if (previous[index]?.title !== current[index]?.title) return false;
  }
  return true;
}

function sameEntryStateOrNote(left: PlanEntry, right: PlanEntry): boolean {
  return left.state === right.state && (left.note ?? "") === (right.note ?? "");
}

export function workPlanDelta(
  previous: readonly PlanEntry[] | null,
  current: readonly PlanEntry[],
): WorkPlanDelta {
  if (previous === null) {
    const changed = current.filter((entry) => entry.state !== "pending");
    return {
      changed: clonePlanEntries(changed),
      finishedCount: null,
      noteOnly: false,
      removedCount: 0,
    };
  }
  const titlesComparable =
    sameTitles(previous, current) && uniqueTitles(previous) && uniqueTitles(current);
  let changed: PlanEntry[] = [];
  let removedCount = 0;
  let noteOnly = false;
  let finishedCount: number | null = null;
  if (titlesComparable) {
    const indices: number[] = [];
    for (let index = 0; index < current.length; index += 1) {
      const before = previous[index];
      const after = current[index];
      if (!before || !after) continue;
      if (!sameEntryStateOrNote(before, after)) indices.push(index);
    }
    changed = clonePlanEntries(indices.map((index) => current[index]!));
    const previousDone = previous.filter((entry) => entry.state === "done").length;
    const currentDone = current.filter((entry) => entry.state === "done").length;
    const reopened = previous.some(
      (entry, index) => entry.state === "done" && current[index]?.state !== "done",
    );
    if (currentDone >= previousDone && !reopened) {
      finishedCount = indices.filter(
        (index) => current[index]?.state === "done" && previous[index]?.state !== "done",
      ).length;
    }
    noteOnly =
      indices.length > 0 &&
      indices.every((index) => {
        const before = previous[index];
        const after = current[index];
        return (
          before !== undefined &&
          after !== undefined &&
          before.state === after.state &&
          (before.note ?? "") !== (after.note ?? "")
        );
      });
  } else {
    const previousByTitle = new Map<string, PlanEntry>();
    const duplicatePrevious = new Set<string>();
    for (const entry of previous) {
      if (previousByTitle.has(entry.title)) duplicatePrevious.add(entry.title);
      else previousByTitle.set(entry.title, entry);
    }
    const duplicateCurrent = new Set<string>();
    const seenCurrent = new Set<string>();
    for (const entry of current) {
      if (seenCurrent.has(entry.title)) duplicateCurrent.add(entry.title);
      else seenCurrent.add(entry.title);
    }
    const currentTitles = new Set(current.map((entry) => entry.title));
    for (const entry of previous) {
      if (!currentTitles.has(entry.title)) removedCount += 1;
    }
    const indices: number[] = [];
    for (let index = 0; index < current.length; index += 1) {
      const after = current[index]!;
      const before = previousByTitle.get(after.title);
      if (before === undefined) {
        indices.push(index);
        continue;
      }
      if (duplicatePrevious.has(after.title)) {
        indices.push(index);
        continue;
      }
      if (duplicateCurrent.has(after.title)) {
        indices.push(index);
        continue;
      }
      if (!sameEntryStateOrNote(before, after)) indices.push(index);
    }
    changed = clonePlanEntries(indices.map((index) => current[index]!));
    if (changed.length === 0 && removedCount > 0) {
      changed = clonePlanEntries(current.filter((entry) => entry.state !== "pending"));
    }
  }
  return { changed, finishedCount, noteOnly, removedCount };
}

export function workPlanUpdateSummary(update: WorkProgressUpdate): {
  summary: string;
  detail: string;
  beforeDone: number | null;
  afterDone: number;
  total: number;
  allDone: boolean;
} {
  const afterDone = update.entries.filter((entry) => entry.state === "done").length;
  const total = update.entries.length;
  const allDone = total > 0 && afterDone === total;
  const changedCount = update.changed.length;
  const finished = update.finishedCount;
  const summary = allDone
    ? t("workProgress.allDone")
    : finished !== null && finished > 0
      ? t("workProgress.finishedMany", { count: finished })
      : changedCount === 1
        ? t("workProgress.stepUpdatedOne")
        : changedCount > 1
          ? t("workProgress.stepsUpdated", { count: changedCount })
          : t("workProgress.progressUpdate");
  const detail =
    update.noteOnly && (finished === null || finished <= 0)
      ? t("workProgress.noteUpdated")
      : finished !== null && finished > 0
        ? changedCount > 1
          ? t("workProgress.changesMany", { count: changedCount })
          : t("workProgress.finishedOne")
        : changedCount === 1
          ? t("workProgress.stepUpdatedOne")
          : changedCount > 1
            ? t("workProgress.changesMany", { count: changedCount })
            : t("workProgress.progressUpdate");
  return {
    summary,
    detail,
    beforeDone: update.previousDone,
    afterDone,
    total,
    allDone,
  };
}

export function planEntriesOf(data: Record<string, unknown>): PlanEntry[] | null {
  if (!Array.isArray(data.entries)) return null;
  const entries: PlanEntry[] = [];
  for (const entry of data.entries) {
    if (typeof entry !== "object" || entry === null) continue;
    const row = entry as Record<string, unknown>;
    if (typeof row.title !== "string") continue;
    if (row.state !== "pending" && row.state !== "doing" && row.state !== "done") continue;
    const parsed: PlanEntry = { title: row.title, state: row.state as PlanState };
    if (typeof row.note === "string" && row.note.trim() !== "") parsed.note = row.note;
    entries.push(parsed);
  }
  return entries;
}
