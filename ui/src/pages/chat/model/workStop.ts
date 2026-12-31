import { type Accessor, createSignal, untrack } from "solid-js";
import type { Chat, GroupApproval } from "@/shared/api";
import { isAudienceApproval, isWaitingApproval } from "@/shared/lib/chat";

// Background work in one Conversation or Thread. The record already names each
// background unit once; this read-only projection deduplicates by its stable
// id and keeps only work that is still active.

const ACTIVE_STATUSES = new Set(["queued", "running", "waiting"]);

export type BackgroundWorkItem = NonNullable<Chat["background"]>[number];

export type BackgroundWorkTone = "running" | "waiting" | "queued";

export function liveBackground(
  background: readonly BackgroundWorkItem[] | undefined,
): BackgroundWorkItem[] {
  const seen = new Set<string>();
  const result: BackgroundWorkItem[] = [];
  for (const item of background ?? []) {
    if (!ACTIVE_STATUSES.has(item.status)) continue;
    if (seen.has(item.subagent)) continue;
    seen.add(item.subagent);
    result.push(item);
  }
  return result;
}

export function backgroundWorkTone(
  background: readonly BackgroundWorkItem[] | undefined,
): BackgroundWorkTone | null {
  const live = liveBackground(background);
  if (live.length === 0) return null;
  if (live.some((item) => item.status === "running")) return "running";
  if (live.some((item) => item.status === "waiting")) return "waiting";
  return "queued";
}

// Whether the reader may stop at least one active background item. A Group
// Thread needs the record's explicit can_stop; a private Chat treats only an
// explicit false as a denial, and its stop attempt refreshes an unknown value
// before acting.
export function canStopBackground(
  background: readonly BackgroundWorkItem[] | undefined,
  requireExplicit: boolean,
): boolean {
  return liveBackground(background).some((item) =>
    requireExplicit ? item.can_stop === true : item.can_stop !== false,
  );
}

// Whether a waiting Approval card is one the signed-in reader must decide:
// their own complete card, or a Group projection addressed directly to them.
// Another member's approval, or one they may only cover, is not "waiting on
// you" for the work row.
export function approvalNeedsMe(card: GroupApproval, viewerId: string): boolean {
  if (!isWaitingApproval(card) || card.expired === true) return false;
  if (!isAudienceApproval(card)) return true;
  if (typeof card.direct === "boolean") return card.direct;
  return card.waiting_on === viewerId && card.can_answer === true;
}

export type WorkStopError = "failed" | "partial";

interface FailedWork {
  main: string[];
  subagents: string[];
}

export interface WorkStopOptions {
  stopSubagent: (subagent: string) => Promise<unknown>;
  // The Conversation or Thread this controller belongs to. A response that
  // lands after the reader switched away is ignored.
  scopeKey: () => string;
  // The current background projection for this scope.
  background: () => readonly BackgroundWorkItem[] | undefined;
  // Active main-lane Runs in this scope that this reader may stop.
  mainRuns: () => readonly string[];
  // Stops one main Run through the page's existing stop path. Returns whether
  // the Space confirmed the stop.
  stopMain: (run: string) => Promise<boolean>;
  // Re-reads the authoritative background list for this scope.
  refresh: () => Promise<readonly BackgroundWorkItem[]>;
  requireExplicitStop: boolean;
}

export interface WorkStopController {
  stopping: Accessor<boolean>;
  error: Accessor<WorkStopError | null>;
  stop: () => Promise<void>;
  retry: () => Promise<void>;
  reset: () => void;
}

interface AttemptResult {
  scopeChanged: boolean;
  failed: FailedWork;
  error: WorkStopError | null;
}

function unique(values: readonly string[]): string[] {
  return [...new Set(values.filter((value) => value !== ""))];
}

// Stops the snapshot of work that existed when the reader pressed Stop:
// main-lane Runs through the existing stop (which cascades), then each
// remaining snapshot Subagent whose ownership and permission still confirm.
// New work that arrives while the commands are in flight is never included.
async function attemptStop(
  options: WorkStopOptions,
  restriction: FailedWork | null,
): Promise<AttemptResult> {
  const scope = options.scopeKey();
  const unchanged = () => options.scopeKey() === scope;
  const empty = { main: [], subagents: [] };
  const changed: AttemptResult = { scopeChanged: true, failed: empty, error: null };

  let mainTargets: string[];
  let backgroundTargets: BackgroundWorkItem[];

  if (restriction === null) {
    const initial = liveBackground(options.background());
    mainTargets = unique(options.mainRuns());
    if (initial.length === 0 && mainTargets.length === 0) {
      return { scopeChanged: false, failed: empty, error: null };
    }
    let confirmed = initial;
    if (initial.some((item) => item.can_stop === undefined)) {
      try {
        const fresh = await options.refresh();
        if (!unchanged()) return changed;
        const byId = new Map(liveBackground(fresh).map((item) => [item.subagent, item]));
        confirmed = initial.flatMap((item) => {
          const current = byId.get(item.subagent);
          return current === undefined ? [] : [current];
        });
      } catch {
        if (!unchanged()) return changed;
        // Permission stays unknown: do not widen it. Only confirmed items act.
        confirmed = initial.map((item) => ({ ...item, can_stop: false }));
      }
    }
    backgroundTargets = confirmed.filter((item) => item.can_stop === true);
  } else {
    let fresh: readonly BackgroundWorkItem[];
    try {
      fresh = await options.refresh();
    } catch {
      if (!unchanged()) return changed;
      return { scopeChanged: false, failed: restriction, error: "failed" };
    }
    if (!unchanged()) return changed;
    const failedIds = new Set(restriction.subagents);
    backgroundTargets = liveBackground(fresh).filter(
      (item) => failedIds.has(item.subagent) && item.can_stop === true,
    );
    const failedMain = new Set(restriction.main);
    mainTargets = unique(options.mainRuns()).filter((run) => failedMain.has(run));
    if (mainTargets.length === 0 && backgroundTargets.length === 0) {
      return { scopeChanged: false, failed: empty, error: null };
    }
  }

  const failedMain: string[] = [];
  let mainStopped = 0;
  for (const run of mainTargets) {
    if (!unchanged()) return changed;
    let ok = false;
    try {
      ok = await options.stopMain(run);
    } catch {
      ok = false;
    }
    if (!unchanged()) return changed;
    if (ok) mainStopped += 1;
    else failedMain.push(run);
  }

  // A main stop cascades its children on the Space. Re-read before stopping
  // anything else so work that already ended is left alone and ownership is
  // checked against the current record.
  let remaining = backgroundTargets;
  if (mainTargets.length > 0 && backgroundTargets.length > 0) {
    try {
      const afterMain = await options.refresh();
      if (!unchanged()) return changed;
      const active = new Map(liveBackground(afterMain).map((item) => [item.subagent, item]));
      remaining = backgroundTargets.flatMap((item) => {
        const current = active.get(item.subagent);
        return current !== undefined && current.can_stop === true ? [current] : [];
      });
    } catch {
      if (!unchanged()) return changed;
    }
  }

  const failedSubagents = new Set<string>();
  const attempted = new Set<string>();
  for (const item of remaining) {
    if (!unchanged()) return changed;
    attempted.add(item.subagent);
    try {
      await options.stopSubagent(item.subagent);
    } catch {
      failedSubagents.add(item.subagent);
    }
  }
  if (!unchanged()) return changed;

  let finalFresh: readonly BackgroundWorkItem[] | null = null;
  if (attempted.size > 0) {
    try {
      finalFresh = await options.refresh();
    } catch {
      finalFresh = null;
    }
    if (!unchanged()) return changed;
  }

  if (finalFresh !== null) {
    const active = new Map(liveBackground(finalFresh).map((item) => [item.subagent, item]));
    for (const id of [...failedSubagents]) {
      const current = active.get(id);
      if (current === undefined || current.can_stop === false) failedSubagents.delete(id);
    }
    for (const id of attempted) {
      if (failedSubagents.has(id)) continue;
      const current = active.get(id);
      if (current !== undefined && current.can_stop !== false) failedSubagents.add(id);
    }
  } else if (attempted.size > 0) {
    // The commands returned, but without a fresh read the page cannot confirm
    // that the snapshot stopped. Keep the attempted ids retryable.
    for (const id of attempted) failedSubagents.add(id);
  }

  const failed: FailedWork = {
    main: failedMain,
    subagents: [...failedSubagents],
  };
  const failedCount = failed.main.length + failed.subagents.length;
  if (failedCount === 0) return { scopeChanged: false, failed: empty, error: null };

  const total = mainTargets.length + backgroundTargets.length;
  const error: WorkStopError = failedCount < total ? "partial" : "failed";
  // A main stop that succeeded and no background failure is already complete.
  if (mainStopped > 0 && failed.main.length === 0 && failed.subagents.length === 0) {
    return { scopeChanged: false, failed: empty, error: null };
  }
  return { scopeChanged: false, failed, error };
}

export function createWorkStopController(options: WorkStopOptions): WorkStopController {
  const [stopping, setStopping] = createSignal(false);
  const [error, setError] = createSignal<WorkStopError | null>(null);
  let failed: FailedWork | null = null;
  let inFlight = 0;
  let pending: number | null = null;
  let activeScope = untrack(() => options.scopeKey());

  function syncScope(): void {
    const scope = untrack(() => options.scopeKey());
    if (scope === activeScope) return;
    activeScope = scope;
    inFlight += 1;
    pending = null;
    setStopping(false);
    setError(null);
    failed = null;
  }

  async function run(restriction: FailedWork | null) {
    syncScope();
    if (pending !== null) return;
    const attempt = ++inFlight;
    pending = attempt;
    const scope = options.scopeKey();
    setStopping(true);
    let result: AttemptResult;
    try {
      result = await attemptStop(options, restriction);
    } catch {
      result = {
        scopeChanged: false,
        failed: restriction ?? { main: [], subagents: [] },
        error: "failed",
      };
    } finally {
      if (pending === attempt) pending = null;
      if (attempt === inFlight && options.scopeKey() === scope) setStopping(false);
    }
    if (result.scopeChanged || attempt !== inFlight || options.scopeKey() !== scope) return;
    if (result.error === null) {
      setError(null);
      failed = null;
      return;
    }
    setError(result.error);
    failed = result.failed;
  }

  return {
    stopping: () => (activeScope === options.scopeKey() ? stopping() : false),
    error: () => (activeScope === options.scopeKey() ? error() : null),
    stop: () => run(null),
    retry: () => {
      const current = failed;
      if (current === null) return Promise.resolve();
      return run({ main: [...current.main], subagents: [...current.subagents] });
    },
    reset: () => {
      inFlight += 1;
      pending = null;
      setStopping(false);
      setError(null);
      failed = null;
      activeScope = untrack(() => options.scopeKey());
    },
  };
}
