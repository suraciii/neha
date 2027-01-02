import { createSignal } from "solid-js";
import type {
  Chat,
  Group,
  PlanEntry,
  RecordEvent,
  TaskView,
  ThreadSummary,
  WorkPlan,
  WorkPlanSummary,
} from "@/shared/api";
import {
  clonePlanEntries,
  cloneWorkPlan,
  compareWorkPlanTimestamps,
  planEntriesOf,
  type WorkProgressReadToken,
  type WorkProgressSnapshot,
  type WorkProgressUpdate,
  workPlanDelta,
  workPlanSummaryFromPlan,
  workPlanSurfaceKey,
} from "./workPlan";

const MAX_UPDATES_PER_SURFACE = 50;
const MAX_SEEN_PER_SURFACE = 256;

interface SurfaceState {
  full: WorkPlan | null;
  summary: WorkPlanSummary | null;
  updates: WorkProgressUpdate[];
  seen: string[];
  word: number;
  read: number;
  clearedAt: string | null;
  settled: boolean;
}

function emptySurface(): SurfaceState {
  return {
    full: null,
    summary: null,
    updates: [],
    seen: [],
    word: 0,
    read: 0,
    clearedAt: null,
    settled: false,
  };
}

function laterTimestamp(...values: (string | null | undefined)[]): string | null {
  let latest: string | null = null;
  for (const value of values) {
    if (!value) continue;
    if (latest === null || compareWorkPlanTimestamps(value, latest) > 0) latest = value;
  }
  return latest;
}

function normalizedThread(thread: string | null | undefined): string | null {
  return thread ? thread : null;
}

function cloneSummary(summary: WorkPlanSummary): WorkPlanSummary {
  return {
    done: summary.done,
    total: summary.total,
    doing_count: summary.doing_count,
    ...(summary.current_title !== undefined ? { current_title: summary.current_title } : {}),
    ...(summary.next_title !== undefined ? { next_title: summary.next_title } : {}),
    updated_at: summary.updated_at,
  };
}

function sameEntries(left: readonly PlanEntry[], right: readonly PlanEntry[]): boolean {
  if (left.length !== right.length) return false;
  for (let index = 0; index < left.length; index += 1) {
    const a = left[index];
    const b = right[index];
    if (!a || !b) return false;
    if (a.title !== b.title || a.state !== b.state || (a.note ?? "") !== (b.note ?? "")) {
      return false;
    }
  }
  return true;
}

function sameSummary(left: WorkPlanSummary | null, right: WorkPlanSummary | null): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  return (
    left.done === right.done &&
    left.total === right.total &&
    left.doing_count === right.doing_count &&
    (left.current_title ?? "") === (right.current_title ?? "") &&
    (left.next_title ?? "") === (right.next_title ?? "") &&
    left.updated_at === right.updated_at
  );
}

export interface WorkPlanStore {
  planOf(chat: string, thread?: string | null): WorkPlan | null;
  summaryOf(chat: string, thread?: string | null): WorkPlanSummary | null;
  hasSurface(chat: string, thread?: string | null): boolean;
  updatesOf(chat: string, thread?: string | null): readonly WorkProgressUpdate[];
  seedSummary(chat: string, thread: string | null | undefined, summary: WorkPlanSummary): void;
  seedPlan(chat: string, thread: string | null | undefined, plan: WorkPlan): void;
  seedChat(chat: Chat): void;
  seedChats(chats: readonly Chat[]): void;
  seedGroup(group: Group): void;
  seedGroups(groups: readonly Group[]): void;
  seedThread(summary: ThreadSummary): void;
  seedThreads(summaries: readonly ThreadSummary[]): void;
  seedTask(task: TaskView): void;
  seedTasks(tasks: readonly TaskView[]): void;
  beginRead(chat: string, thread?: string | null): WorkProgressReadToken;
  applyRead(token: WorkProgressReadToken, snapshot: WorkProgressSnapshot): void;
  applyEvent(event: RecordEvent): void;
  clear(chat: string, thread?: string | null, at?: string): void;
  reset(): void;
}

export function createWorkPlanStore(): WorkPlanStore {
  const [surfaces, setSurfaces] = createSignal<Record<string, SurfaceState>>(
    {},
    { ownedWrite: true },
  );

  function updateSurface(
    key: string,
    update: (current: SurfaceState) => SurfaceState | null,
  ): void {
    setSurfaces((current) => {
      const existing = current[key] ?? emptySurface();
      const next = update(existing);
      if (next === null || next === existing) return current;
      return { ...current, [key]: next };
    });
  }

  function summaryOf(chat: string, thread?: string | null): WorkPlanSummary | null {
    const surface = surfaces()[workPlanSurfaceKey(chat, thread)];
    if (!surface) return null;
    if (surface.full) return workPlanSummaryFromPlan(surface.full);
    return surface.summary;
  }

  function planOf(chat: string, thread?: string | null): WorkPlan | null {
    return surfaces()[workPlanSurfaceKey(chat, thread)]?.full ?? null;
  }

  function hasSurface(chat: string, thread?: string | null): boolean {
    return surfaces()[workPlanSurfaceKey(chat, thread)]?.settled === true;
  }

  function updatesOf(chat: string, thread?: string | null): readonly WorkProgressUpdate[] {
    return surfaces()[workPlanSurfaceKey(chat, thread)]?.updates ?? [];
  }

  function seedSummary(
    chat: string,
    thread: string | null | undefined,
    summary: WorkPlanSummary,
  ): void {
    const key = workPlanSurfaceKey(chat, thread);
    updateSurface(key, (current) => {
      const incoming = cloneSummary(summary);
      if (
        current.clearedAt !== null &&
        compareWorkPlanTimestamps(incoming.updated_at, current.clearedAt) <= 0
      ) {
        return current;
      }
      if (current.full) {
        const order = compareWorkPlanTimestamps(incoming.updated_at, current.full.updated_at);
        if (order < 0) return current;
        if (order === 0) {
          // The full plan already carries these entries; keep it.
          return current;
        }
        return {
          ...current,
          full: null,
          summary: incoming,
          word: current.word + 1,
          settled: true,
        };
      }
      if (current.summary) {
        const order = compareWorkPlanTimestamps(incoming.updated_at, current.summary.updated_at);
        if (order < 0) return current;
        if (order === 0 && sameSummary(current.summary, incoming)) return current;
      }
      return {
        ...current,
        summary: incoming,
        word: current.word + 1,
        settled: true,
      };
    });
  }

  function seedPlan(chat: string, thread: string | null | undefined, plan: WorkPlan): void {
    const key = workPlanSurfaceKey(chat, thread);
    updateSurface(key, (current) => {
      const incoming = cloneWorkPlan(plan);
      const summary = workPlanSummaryFromPlan(incoming);
      if (
        current.clearedAt !== null &&
        compareWorkPlanTimestamps(incoming.updated_at, current.clearedAt) <= 0
      ) {
        return current;
      }
      if (current.full) {
        const order = compareWorkPlanTimestamps(incoming.updated_at, current.full.updated_at);
        if (order < 0) return current;
        if (order === 0 && sameEntries(current.full.entries, incoming.entries)) {
          return current;
        }
        if (order === 0) {
          return {
            ...current,
            full: incoming,
            summary,
            word: current.word + 1,
            settled: true,
          };
        }
      }
      if (current.summary) {
        const order = compareWorkPlanTimestamps(incoming.updated_at, current.summary.updated_at);
        if (order < 0) return current;
      }
      return {
        ...current,
        full: incoming,
        summary,
        word: current.word + 1,
        settled: true,
      };
    });
  }

  function clear(chat: string, thread?: string | null, at?: string): void {
    const key = workPlanSurfaceKey(chat, thread);
    updateSurface(key, (current) => {
      const clearedAt = laterTimestamp(
        current.clearedAt,
        at,
        current.full?.updated_at,
        current.summary?.updated_at,
      );
      if (
        current.full === null &&
        current.summary === null &&
        current.clearedAt === clearedAt &&
        current.settled
      ) {
        return current;
      }
      return {
        ...current,
        full: null,
        summary: null,
        clearedAt,
        settled: true,
        word: current.word + 1,
      };
    });
  }

  function seedChat(chat: Chat): void {
    if (chat.work_plan_summary) seedSummary(chat.id, null, chat.work_plan_summary);
  }

  function seedChats(chats: readonly Chat[]): void {
    for (const chat of chats) seedChat(chat);
  }

  function seedGroup(group: Group): void {
    for (const run of group.active_runs) {
      if (!run.thread_id) continue;
      if (run.work_plan_summary) seedSummary(group.id, run.thread_id, run.work_plan_summary);
    }
  }

  function seedGroups(groups: readonly Group[]): void {
    for (const group of groups) seedGroup(group);
  }

  function seedThread(summary: ThreadSummary): void {
    const chat = summary.thread.chat;
    const thread = summary.thread.id;
    if (summary.work_plan) {
      seedPlan(chat, thread, summary.work_plan);
      return;
    }
    if (summary.thread.work_plan_summary) {
      seedSummary(chat, thread, summary.thread.work_plan_summary);
    }
  }

  function seedThreads(summaries: readonly ThreadSummary[]): void {
    for (const summary of summaries) seedThread(summary);
  }

  function seedTask(task: TaskView): void {
    if (task.work_plan_summary) seedSummary(task.group, task.thread, task.work_plan_summary);
  }

  function seedTasks(tasks: readonly TaskView[]): void {
    for (const task of tasks) seedTask(task);
  }

  function beginRead(chat: string, thread?: string | null): WorkProgressReadToken {
    const key = workPlanSurfaceKey(chat, thread);
    const surface = surfaces()[key] ?? emptySurface();
    const read = surface.read + 1;
    updateSurface(key, (current) => ({ ...current, read }));
    return { chat, thread: normalizedThread(thread), word: surface.word, read };
  }

  function applyRead(token: WorkProgressReadToken, snapshot: WorkProgressSnapshot): void {
    const key = workPlanSurfaceKey(token.chat, token.thread);
    updateSurface(key, (current) => {
      if (current.read !== token.read || current.word !== token.word) return current;
      let full = current.full;
      let summary = current.summary;
      let clearedAt = current.clearedAt;
      if (snapshot.plan !== undefined) {
        if (snapshot.plan) {
          const incoming = cloneWorkPlan(snapshot.plan);
          const blockedByClear =
            clearedAt !== null && compareWorkPlanTimestamps(incoming.updated_at, clearedAt) <= 0;
          const blockedByNewer =
            (full !== null &&
              compareWorkPlanTimestamps(incoming.updated_at, full.updated_at) < 0) ||
            (full === null &&
              summary !== null &&
              compareWorkPlanTimestamps(incoming.updated_at, summary.updated_at) < 0);
          if (!blockedByClear && !blockedByNewer) {
            full = incoming;
            summary = workPlanSummaryFromPlan(incoming);
          }
        } else {
          const cleared = snapshot.summary ? cloneSummary(snapshot.summary) : null;
          if (cleared !== null) {
            const blockedByClear =
              clearedAt !== null && compareWorkPlanTimestamps(cleared.updated_at, clearedAt) <= 0;
            if (!blockedByClear) {
              full = null;
              summary = cleared;
            }
          } else {
            clearedAt = laterTimestamp(clearedAt, full?.updated_at, summary?.updated_at);
            full = null;
            summary = null;
          }
        }
      } else if (snapshot.summary !== undefined) {
        if (snapshot.summary === null) {
          clearedAt = laterTimestamp(clearedAt, full?.updated_at, summary?.updated_at);
          full = null;
          summary = null;
        } else {
          const incoming = cloneSummary(snapshot.summary);
          const blockedByClear =
            clearedAt !== null && compareWorkPlanTimestamps(incoming.updated_at, clearedAt) <= 0;
          if (!blockedByClear) {
            if (full) {
              const order = compareWorkPlanTimestamps(incoming.updated_at, full.updated_at);
              if (order > 0) full = null;
              if (order >= 0) summary = incoming;
            } else {
              summary = incoming;
            }
          }
        }
      }
      if (
        full === current.full &&
        sameSummary(summary, current.summary) &&
        clearedAt === current.clearedAt &&
        current.settled
      ) {
        return current;
      }
      return { ...current, full, summary, clearedAt, settled: true };
    });
  }

  function applyEvent(event: RecordEvent): void {
    if (event.kind !== "neha.work_plan.updated") return;
    const data = event.data as Record<string, unknown>;
    const chat = typeof data.chat === "string" ? data.chat : null;
    if (chat === null) return;
    const thread = normalizedThread(typeof data.thread === "string" ? data.thread : null);
    const entries = planEntriesOf(data);
    if (entries === null) return;
    const seq = event.seq;
    const key = workPlanSurfaceKey(chat, thread);
    updateSurface(key, (current) => {
      if (seq !== "" && current.seen.includes(seq)) return current;
      const snapshotAt = laterTimestamp(
        current.clearedAt,
        current.full?.updated_at,
        current.summary?.updated_at,
      );
      if (snapshotAt !== null && compareWorkPlanTimestamps(event.at, snapshotAt) < 0) {
        return current;
      }
      const seen = seq === "" ? current.seen : [...current.seen, seq].slice(-MAX_SEEN_PER_SURFACE);
      if (entries.length === 0) {
        const clearedAt = laterTimestamp(
          current.clearedAt,
          event.at,
          current.full?.updated_at,
          current.summary?.updated_at,
        );
        return {
          ...current,
          full: null,
          summary: null,
          clearedAt,
          settled: true,
          seen,
          word: current.word + 1,
        };
      }
      const nextPlan: WorkPlan = {
        entries: clonePlanEntries(entries),
        updated_at: event.at,
        ...(event.author?.id ? { updated_by: event.author.id } : {}),
      };
      const previousEntries = current.full?.entries ?? null;
      const previousDone =
        current.summary?.done ??
        (current.full
          ? current.full.entries.filter((entry) => entry.state === "done").length
          : null);
      const previousTotal = current.summary?.total ?? current.full?.entries.length ?? null;
      const delta = workPlanDelta(previousEntries, entries);
      const update: WorkProgressUpdate = {
        id: seq || `${event.at}:${chat}:${thread ?? ""}:${current.word}`,
        seq,
        at: event.at,
        chat,
        thread,
        run: typeof data.run === "string" ? data.run : null,
        authorId: event.author?.id ?? null,
        entries: clonePlanEntries(entries),
        previousEntries: previousEntries ? clonePlanEntries(previousEntries) : null,
        previousDone,
        previousTotal,
        changed: delta.changed,
        finishedCount: delta.finishedCount,
        noteOnly: delta.noteOnly,
        removedCount: delta.removedCount,
      };
      return {
        ...current,
        full: nextPlan,
        summary: workPlanSummaryFromPlan(nextPlan),
        updates: [...current.updates, update].slice(-MAX_UPDATES_PER_SURFACE),
        seen,
        word: current.word + 1,
        settled: true,
      };
    });
  }

  function reset(): void {
    setSurfaces({});
  }

  return {
    planOf,
    summaryOf,
    hasSurface,
    updatesOf,
    seedSummary,
    seedPlan,
    seedChat,
    seedChats,
    seedGroup,
    seedGroups,
    seedThread,
    seedThreads,
    seedTask,
    seedTasks,
    beginRead,
    applyRead,
    applyEvent,
    clear,
    reset,
  };
}
