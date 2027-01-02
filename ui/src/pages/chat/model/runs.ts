// The chat page's projection of a Chat's Runs, read from the record's
// events: how far each Run has come, how it ended, and what it did.

import type {
  PlanEntry,
  PlanProgress,
  RunActivity,
  RunView,
  ToolAction,
  Usage,
} from "@/shared/api";
import { hasUsage } from "@/shared/lib/usage";

// Where the followed Run is: in the queue, working, or waiting for an approval.
export type RunStep = "queued" | "running" | "waiting";

// How far a Run has come. It only moves up, until a decision lets it work again.
export function rank(step: RunStep): number {
  return step === "queued" ? 0 : step === "running" ? 1 : 2;
}

// How the followed Run ended: whether it failed or was stopped, and why it
// failed.
export interface RunOutcome {
  failed: boolean;
  stopped: boolean;
  // Whether the record says a User stopped the Run. A `cancelled` Run from a
  // queue yield or cascade is not a User Stop.
  userStopped?: boolean;
  error: string | null;
  // The stable failure class, when the record names one.
  errorCode?: string | null;
}

// What the page knows about the Runs of one Chat: the Runs that still hold it
// (queued, running, or waiting for an approval) and how the latest Run to end
// ended. Every run and approval event merges into this one projection, so a
// sibling Run that ends never takes the Chat's state with it.
export interface ChatRuns {
  active: Record<string, RunStep>;
  last: "succeeded" | "failed" | "stopped" | null;
}

export function outcomeOf(
  status: RunView["status"],
  error: string | null,
  errorCode: string | null = null,
): RunOutcome {
  return {
    failed: status === "failed",
    stopped: status === "cancelled",
    error: status === "failed" ? error : null,
    errorCode: status === "failed" ? errorCode : null,
  };
}

// How the record says a Run ended, from the events that name it.
export function outcomeFrom(data: Record<string, unknown>): RunOutcome {
  const error = typeof data.error === "string" ? data.error : null;
  const errorCode = typeof data.error_code === "string" ? data.error_code : null;
  return {
    failed: data.status === "failed",
    stopped: data.status === "cancelled",
    userStopped: data.stop_cause === "user_stop",
    error: data.status === "failed" ? error : null,
    errorCode: data.status === "failed" ? errorCode : null,
  };
}

// How the record says one action ended. An action that ran past its time limit
// failed; one whose result never returned is unknown.
export function actionStatusOf(status: unknown): ToolAction["status"] {
  if (status === "succeeded") return "succeeded";
  if (status === "failed" || status === "timed_out") return "failed";
  if (status === "unknown") return "unknown";
  return "unknown";
}

// The plan entries a `neha.run.planned` or `neha.work_plan.updated` event
// carries. The record writes the whole list each time, so the caller replaces
// what it held; each entry the page cannot read is left out rather than guessed
// at.
export function planEntriesOf(data: Record<string, unknown>): PlanEntry[] | null {
  if (!Array.isArray(data.entries)) return null;
  const entries: PlanEntry[] = [];
  for (const entry of data.entries) {
    if (typeof entry !== "object" || entry === null) continue;
    const row = entry as Record<string, unknown>;
    if (typeof row.title !== "string") continue;
    if (row.state !== "pending" && row.state !== "doing" && row.state !== "done") continue;
    const parsed: PlanEntry = { title: row.title, state: row.state };
    if (typeof row.note === "string" && row.note.trim() !== "") parsed.note = row.note;
    entries.push(parsed);
  }
  return entries;
}

// Whether an action's status says it is over, so a later word may replace it.
export function ended(status: ToolAction["status"]): boolean {
  return status === "succeeded" || status === "failed";
}

// The step an event names, when it names one.
export function stepOf(data: Record<string, unknown>): number {
  return typeof data.step === "number" ? data.step : 0;
}

// The action an event names, when it names one.
export function actionOf(data: Record<string, unknown>): string {
  return typeof data.action === "string" ? data.action : "";
}

// The tool an event names, when it names one.
export function serverOf(data: Record<string, unknown>): string | null {
  return typeof data.server === "string" ? data.server : null;
}

export function toolOf(data: Record<string, unknown>): string {
  return typeof data.tool === "string" ? data.tool : "";
}

// The failed Run's activity: what it did, the plan it held, and why it failed.
export function failActivity(
  current: RunActivity | null,
  run: string,
  error: string | null,
  plan: PlanEntry[] = [],
  usage: Usage | null = null,
  errorCode: string | null = null,
): RunActivity {
  const mine = current && current.run === run ? current : null;
  return {
    ...(mine ?? {}),
    run,
    step: mine?.step ?? 0,
    actions: mine ? mine.actions.map((action) => ({ ...action })) : [],
    plan: (mine ? mine.plan : plan).map((entry) => ({ ...entry })),
    files: mine ? [...mine.files] : [],
    error,
    errorCode,
    failed: true,
    usage: usage ?? mine?.usage ?? null,
  };
}

// A stopped Run keeps one quiet row in the stream, so its end is visible and
// never a silent reset. It has no error: nothing failed.
export function stopActivity(
  current: RunActivity | null,
  run: string,
  plan: PlanEntry[] = [],
  usage: Usage | null = null,
): RunActivity {
  const mine = current && current.run === run ? current : null;
  return {
    ...(mine ?? {}),
    run,
    step: mine?.step ?? 0,
    actions: mine ? mine.actions.map((action) => ({ ...action })) : [],
    plan: (mine ? mine.plan : plan).map((entry) => ({ ...entry })),
    files: mine ? [...mine.files] : [],
    error: null,
    errorCode: null,
    stopped: true,
    usage: usage ?? mine?.usage ?? null,
  };
}

// Whether a stopped row keeps work the reader would lose if a later empty
// queued Run's row replaced it.
export function stoppedActivityHasWork(activity: RunActivity): boolean {
  return (
    activity.step > 0 ||
    activity.actions.length > 0 ||
    activity.plan.length > 0 ||
    activity.files.length > 0 ||
    (activity.webActivities?.length ?? 0) > 0 ||
    (activity.subagents?.length ?? 0) > 0 ||
    (activity.windowPreviews?.length ?? 0) > 0 ||
    hasUsage(activity.usage)
  );
}

// What a Chat's Run is doing, read from its activity once.
//
// The Chat's activity row, the roster's Working badge, and the Computer panel
// all name the work a Run has done and the work it does now. They read the same
// rules here, so a plan's count, a Run's tools, and why it failed mean the same
// thing wherever the reader meets them.

// The count a progress bar and its label both show.
export function planProgress(plan: readonly PlanEntry[]): PlanProgress {
  return {
    done: plan.filter((entry) => entry.state === "done").length,
    total: plan.length,
  };
}

// Why a Run failed: its own reason, else the last action that failed.
export function runFailure(activity: RunActivity): string | null {
  if (activity.error) return activity.error;
  const failed = activity.actions.filter((action) => action.status === "failed");
  return failed.length > 0 ? (failed[failed.length - 1]?.error ?? null) : null;
}
