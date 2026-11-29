// What a Chat's Run is doing, read from its activity once.
//
// The Chat's activity row and the Computer panel both name the work a Run has
// done and the work it does now. They read the same rules here, so a plan's
// count, a Run's tools, and why it failed mean the same thing wherever the
// reader meets them.
import type { PlanEntry, RunActivity, ToolAction } from "../types";

// How far a Run's plan has come: the lines that are done, out of every line.
export interface PlanProgress {
  done: number;
  total: number;
}

// The count a progress bar and its label both show.
export function planProgress(plan: readonly PlanEntry[]): PlanProgress {
  return {
    done: plan.filter((entry) => entry.state === "done").length,
    total: plan.length,
  };
}

// The tools a Run used, each named once, in the order it used them.
export function usedTools(actions: readonly ToolAction[]): string {
  const names: string[] = [];
  for (const action of actions) {
    if (!names.includes(action.tool)) names.push(action.tool);
  }
  return names.join(", ");
}

// The tool the Run works with now: the newest action still running. An action
// that already ended names no current work.
export function runningTool(actions: readonly ToolAction[]): string | null {
  for (let index = actions.length - 1; index >= 0; index -= 1) {
    const action = actions[index];
    if (action?.status === "running") return action.tool;
  }
  return null;
}

// Why a Run failed: its own reason, else the last action that failed.
export function runFailure(activity: RunActivity): string | null {
  if (activity.error) return activity.error;
  const failed = activity.actions.filter((action) => action.status === "failed");
  return failed.length > 0 ? (failed[failed.length - 1]?.error ?? null) : null;
}
