// The chat page's projection of a Chat's Runs, read from the record's
// events: how far each Run has come, how it ended, and what it did.

import type { PlanEntry, RunActivity, RunView, ToolAction } from "@/shared/api/wire";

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
  error: string | null;
}

// What the page knows about the Runs of one Chat: the Runs that still hold it
// (queued, running, or waiting for an approval) and how the latest Run to end
// ended. Every run and approval event merges into this one projection, so a
// sibling Run that ends never takes the Chat's state with it.
export interface ChatRuns {
  active: Record<string, RunStep>;
  last: "succeeded" | "failed" | "stopped" | null;
}

export function outcomeOf(status: RunView["status"], error: string | null): RunOutcome {
  return {
    failed: status === "failed",
    stopped: status === "cancelled",
    error: status === "failed" ? error : null,
  };
}

// How the record says a Run ended, from the events that name it.
export function outcomeFrom(data: Record<string, unknown>): RunOutcome {
  const error = typeof data.error === "string" ? data.error : null;
  return {
    failed: data.status === "failed",
    stopped: data.status === "cancelled",
    error: data.status === "failed" ? error : null,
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

// The plan entries a `neha.run.planned` event carries. The record writes the
// whole list each time, so the caller replaces what it held; each entry the page
// cannot read is left out rather than guessed at.
export function planEntriesOf(data: Record<string, unknown>): PlanEntry[] | null {
  if (!Array.isArray(data.entries)) return null;
  const entries: PlanEntry[] = [];
  for (const entry of data.entries) {
    if (typeof entry !== "object" || entry === null) continue;
    const row = entry as Record<string, unknown>;
    if (typeof row.title !== "string") continue;
    if (row.state !== "pending" && row.state !== "doing" && row.state !== "done") continue;
    entries.push({ title: row.title, state: row.state });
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
export function toolOf(data: Record<string, unknown>): string {
  return typeof data.tool === "string" ? data.tool : "";
}

// The failed Run's activity: what it did, the plan it held, and why it failed.
export function failActivity(
  current: RunActivity | null,
  run: string,
  error: string | null,
  plan: PlanEntry[] = [],
): RunActivity {
  const mine = current && current.run === run ? current : null;
  return {
    run,
    step: mine?.step ?? 0,
    actions: mine ? mine.actions.map((action) => ({ ...action })) : [],
    plan: (mine ? mine.plan : plan).map((entry) => ({ ...entry })),
    files: mine ? [...mine.files] : [],
    error,
  };
}

// A stopped Run keeps one quiet row in the stream, so its end is visible and
// never a silent reset. It has no error: nothing failed.
export function stopActivity(
  current: RunActivity | null,
  run: string,
  plan: PlanEntry[] = [],
): RunActivity {
  const mine = current && current.run === run ? current : null;
  return {
    run,
    step: mine?.step ?? 0,
    actions: mine ? mine.actions.map((action) => ({ ...action })) : [],
    plan: (mine ? mine.plan : plan).map((entry) => ({ ...entry })),
    files: mine ? [...mine.files] : [],
    error: null,
    stopped: true,
  };
}
