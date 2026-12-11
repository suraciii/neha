//! The Standing Work slice of the fake Space: its rows, history, recorded
//! writes, reset, and command answers.

import type {
  CommandResultMap,
  EventKind,
  StandingWorkFireView,
  StandingWorkUpdate,
  StandingWorkView,
} from "@/shared/api";

export interface StandingWorkRunResult {
  work: string;
  outcome?: StandingWorkFireView["outcome"];
  run?: string;
  status?: string;
}

export interface StandingWorkState {
  standingWorkSupported: boolean;
  standingWork: StandingWorkView[];
  standingHistory: Record<string, StandingWorkFireView[]>;
  standingUpdates: StandingWorkUpdate[];
  standingRemoves: string[];
  standingRuns: string[];
  standingHistoryReads: { work: string; limit?: number | null }[];
  standingRunResult: StandingWorkRunResult | null;
  standingWorkPaused: boolean;
}

export function standingWorkState(): StandingWorkState {
  return {
    standingWorkSupported: true,
    standingWork: [],
    standingHistory: {},
    standingUpdates: [],
    standingRemoves: [],
    standingRuns: [],
    standingHistoryReads: [],
    standingRunResult: null,
    standingWorkPaused: false,
  };
}

export function resetStandingWork(state: StandingWorkState): void {
  Object.assign(state, standingWorkState());
}

export function standingWorkList(
  state: StandingWorkState,
  args: unknown,
): CommandResultMap["standing_work_list"] {
  const asked = args as { bot?: string | null } | undefined;
  const bot = asked?.bot ?? null;
  return JSON.parse(
    JSON.stringify(
      bot === null ? state.standingWork : state.standingWork.filter((work) => work.bot === bot),
    ),
  ) satisfies CommandResultMap["standing_work_list"];
}

export function standingWorkHistory(
  state: StandingWorkState,
  args: unknown,
): CommandResultMap["standing_work_history"] {
  const asked = args as { work: string; limit?: number | null };
  state.standingHistoryReads.push(asked);
  return JSON.parse(
    JSON.stringify((state.standingHistory[asked.work] ?? []).slice(0, asked.limit ?? 20)),
  ) satisfies CommandResultMap["standing_work_history"];
}

export function standingWorkUpdate(
  state: StandingWorkState,
  accountId: string,
  emit: (kind: EventKind, data: Record<string, unknown>) => void,
  refuse: (code: string, message: string) => Error,
  args: unknown,
): CommandResultMap["standing_work_update"] {
  const asked = args as StandingWorkUpdate;
  state.standingUpdates.push(asked);
  const current = state.standingWork.find((work) => work.work === asked.work);
  if (!current) throw refuse("not_found", "no such Standing Work");
  const next: StandingWorkView = {
    ...current,
    ...(asked.name !== undefined && asked.name !== null ? { name: asked.name } : {}),
    ...(asked.trigger !== undefined && asked.trigger !== null ? { trigger: asked.trigger } : {}),
    ...(asked.prompt !== undefined && asked.prompt !== null ? { prompt: asked.prompt } : {}),
    ...(asked.paused !== undefined && asked.paused !== null
      ? { paused: asked.paused, next_due: asked.paused ? null : current.next_due }
      : {}),
  };
  state.standingWork = state.standingWork.map((work) => (work.work === asked.work ? next : work));
  emit("neha.standing_work.updated", { ...asked });
  return { user: accountId, work: next } satisfies CommandResultMap["standing_work_update"];
}

export function standingWorkRemove(
  state: StandingWorkState,
  accountId: string,
  emit: (kind: EventKind, data: Record<string, unknown>) => void,
  args: unknown,
): CommandResultMap["standing_work_remove"] {
  const asked = args as { work: string };
  state.standingRemoves.push(asked.work);
  state.standingWork = state.standingWork.filter((work) => work.work !== asked.work);
  emit("neha.standing_work.removed", { work: asked.work });
  return {
    user: accountId,
    work: asked.work,
    removed: true,
  } satisfies CommandResultMap["standing_work_remove"];
}

export function standingWorkRun(
  state: StandingWorkState,
  accountId: string,
  emit: (kind: EventKind, data: Record<string, unknown>) => void,
  args: unknown,
): CommandResultMap["standing_work_run"] {
  const asked = args as { work: string };
  state.standingRuns.push(asked.work);
  const result = state.standingRunResult ?? {
    work: asked.work,
    outcome: { kind: "started", run: "sr1" } as StandingWorkFireView["outcome"],
  };
  if (result.outcome) {
    emit("neha.standing_work.fired", {
      work: asked.work,
      scheduled_at: "2026-01-08T09:00:00.000Z",
      manual: true,
      outcome: result.outcome,
    });
    return { user: accountId, work: asked.work, outcome: result.outcome };
  }
  return { user: accountId, work: asked.work, run: result.run ?? "", status: "checking" };
}
