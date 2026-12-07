//! The Automation slice of the fake Space: its rows, history, recorded
//! writes, reset, and command answers.

import type { AutomationFireView, AutomationUpdate, AutomationView, EventKind } from "@/shared/api";

export interface AutomationRunResult {
  work: string;
  outcome?: AutomationFireView["outcome"];
  run?: string;
  status?: string;
}

export interface AutomationState {
  automationSupported: boolean;
  automation: AutomationView[];
  automationHistory: Record<string, AutomationFireView[]>;
  automationUpdates: AutomationUpdate[];
  automationRemoves: string[];
  automationRuns: string[];
  automationHistoryReads: { work: string; limit?: number | null }[];
  automationRunResult: AutomationRunResult | null;
  automationPaused: boolean;
}

export function automationState(): AutomationState {
  return {
    automationSupported: true,
    automation: [],
    automationHistory: {},
    automationUpdates: [],
    automationRemoves: [],
    automationRuns: [],
    automationHistoryReads: [],
    automationRunResult: null,
    automationPaused: false,
  };
}

export function resetAutomation(state: AutomationState): void {
  Object.assign(state, automationState());
}

export function automationList<T>(state: AutomationState, args: unknown): T {
  const asked = args as { bot: string };
  return JSON.parse(JSON.stringify(state.automation.filter((work) => work.bot === asked.bot))) as T;
}

export function automationHistory<T>(state: AutomationState, args: unknown): T {
  const asked = args as { work: string; limit?: number | null };
  state.automationHistoryReads.push(asked);
  return JSON.parse(
    JSON.stringify((state.automationHistory[asked.work] ?? []).slice(0, asked.limit ?? 20)),
  ) as T;
}

export function automationUpdate<T>(
  state: AutomationState,
  accountId: string,
  emit: (kind: EventKind, data: Record<string, unknown>) => void,
  refuse: (code: string, message: string) => Error,
  args: unknown,
): T {
  const asked = args as AutomationUpdate;
  state.automationUpdates.push(asked);
  const current = state.automation.find((work) => work.work === asked.work);
  if (!current) throw refuse("not_found", "no such Automation");
  const next: AutomationView = {
    ...current,
    ...(asked.name !== undefined && asked.name !== null ? { name: asked.name } : {}),
    ...(asked.trigger !== undefined && asked.trigger !== null ? { trigger: asked.trigger } : {}),
    ...(asked.prompt !== undefined && asked.prompt !== null ? { prompt: asked.prompt } : {}),
    ...(asked.paused !== undefined && asked.paused !== null
      ? { paused: asked.paused, next_due: asked.paused ? null : current.next_due }
      : {}),
  };
  state.automation = state.automation.map((work) => (work.work === asked.work ? next : work));
  emit("neha.automation.updated", { ...asked });
  return { user: accountId, work: next } as T;
}

export function automationRemove<T>(
  state: AutomationState,
  accountId: string,
  emit: (kind: EventKind, data: Record<string, unknown>) => void,
  args: unknown,
): T {
  const asked = args as { work: string };
  state.automationRemoves.push(asked.work);
  state.automation = state.automation.filter((work) => work.work !== asked.work);
  emit("neha.automation.removed", { work: asked.work });
  return { user: accountId, work: asked.work, removed: true } as T;
}

export function automationRun<T>(
  state: AutomationState,
  emit: (kind: EventKind, data: Record<string, unknown>) => void,
  args: unknown,
): T {
  const asked = args as { work: string };
  state.automationRuns.push(asked.work);
  const result = state.automationRunResult ?? {
    work: asked.work,
    outcome: { kind: "started", run: "sr1" } as AutomationFireView["outcome"],
  };
  if (result.outcome) {
    emit("neha.automation.fired", {
      work: asked.work,
      scheduled_at: "2026-01-08T09:00:00.000Z",
      manual: true,
      outcome: result.outcome,
    });
  }
  return result as T;
}
