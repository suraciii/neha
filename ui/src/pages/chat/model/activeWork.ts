//! The Bot's live active work: one read, its count vocabulary, and the row
//! helpers the overview, Activity entry, and shared worklist read.

import { type Accessor, createEffect, createSignal, onCleanup } from "solid-js";
import type { BotActiveRunsResult, Commands, RunListItem } from "@/shared/api";
import { t } from "@/shared/i18n";
import { cleanWorkTitle } from "@/shared/lib/format";
import type { IconName } from "@/shared/ui/Icon";

export type ActiveGroup = "waiting" | "running" | "queued";
export type ActiveCountKind = ActiveGroup;

export interface ActiveWorkFocus {
  chat: string;
  thread: string | null;
}

export interface ActiveCountPart {
  kind: ActiveCountKind;
  value: string;
}

export interface ActiveWorkController {
  data: Accessor<BotActiveRunsResult | null>;
  loading: Accessor<boolean>;
  error: Accessor<string | null>;
  refresh: () => Promise<void>;
  removeRun: (run: RunListItem) => void;
}

export function activeGroupOf(run: RunListItem): ActiveGroup {
  if (run.status === "waiting") return "waiting";
  if (
    run.status === "queued" ||
    run.queue_reason === "recovering" ||
    run.queue_reason === "computer_offline"
  ) {
    return "queued";
  }
  if (run.status === "running") return "running";
  return "queued";
}

export function activeCounts(data: BotActiveRunsResult | null): {
  waiting: number;
  running: number;
  queued: number;
  executing: number;
  limit: number;
  opaque: number;
  full: boolean;
  busy: boolean;
  total: number;
  ratio: string;
} {
  const waiting = data?.waiting_main ?? 0;
  const executing = data?.executing_main ?? 0;
  const queued = data?.queued_main ?? 0;
  const limit = data?.max_concurrent_runs_per_bot ?? 0;
  const opaque = data?.opaque_busy_count ?? 0;
  const full = limit > 0 && executing >= limit;
  const busy = full || queued > 0;
  return {
    waiting,
    running: executing,
    queued,
    executing,
    limit,
    opaque,
    full,
    busy,
    total: waiting + executing + queued,
    ratio: `${executing}/${limit}`,
  };
}

// The compact meter parts one summary card or top bar shows. The L2 top bar
// omits Waiting when the first group already names it; the L1 card keeps it.
export function countParts(data: BotActiveRunsResult | null, header: boolean): ActiveCountPart[] {
  const counts = activeCounts(data);
  const parts: ActiveCountPart[] = [];
  if (counts.waiting > 0 && (!header || (counts.running === 0 && counts.queued === 0))) {
    parts.push({ kind: "waiting", value: String(counts.waiting) });
  }
  if (counts.running > 0 || counts.busy) {
    parts.push({
      kind: "running",
      value: counts.busy ? counts.ratio : String(counts.running),
    });
  }
  if (counts.queued > 0) {
    parts.push({ kind: "queued", value: String(counts.queued) });
  }
  return parts;
}

export function countPartLabel(kind: ActiveCountKind, value: string): string {
  if (kind === "waiting") return `${t("active.count.waiting")} ${value}`;
  if (kind === "running") return `${t("active.count.running")} ${value}`;
  return `${t("active.count.queued")} ${value}`;
}

export function countsLabel(data: BotActiveRunsResult | null, offline = false): string {
  const parts = countParts(data, false).map((part) => countPartLabel(part.kind, part.value));
  if (offline) parts.unshift(t("active.offline"));
  return parts.join(" · ");
}

export function isSoloCurrent(
  data: BotActiveRunsResult | null,
  currentChat: string | null | undefined,
): boolean {
  if (data === null || currentChat === null || currentChat === undefined) return false;
  const counts = activeCounts(data);
  if (counts.total !== 1 || counts.opaque > 0) return false;
  const only = data.runs[0];
  return (
    data.runs.length === 1 &&
    only !== undefined &&
    only.chat === currentChat &&
    activeGroupOf(only) !== "queued"
  );
}

export function isAggregate(
  data: BotActiveRunsResult | null,
  currentChat: string | null | undefined,
): boolean {
  return activeCounts(data).total > 0 && !isSoloCurrent(data, currentChat);
}

export function isSoloAt(
  data: BotActiveRunsResult | null,
  focus: ActiveWorkFocus | null | undefined,
): boolean {
  if (data === null || focus === null || focus === undefined) return false;
  const counts = activeCounts(data);
  if (counts.total !== 1 || counts.opaque > 0) return false;
  const only = data.runs[0];
  return (
    data.runs.length === 1 &&
    only !== undefined &&
    only.chat === focus.chat &&
    (only.thread_id ?? null) === focus.thread &&
    activeGroupOf(only) !== "queued"
  );
}

export function isAggregateAt(
  data: BotActiveRunsResult | null,
  focus: ActiveWorkFocus | null | undefined,
): boolean {
  return activeCounts(data).total > 0 && !isSoloAt(data, focus);
}

export function waitingRun(data: BotActiveRunsResult | null): RunListItem | null {
  return data?.runs.find((run) => activeGroupOf(run) === "waiting") ?? null;
}

export function runsOfGroup(data: BotActiveRunsResult | null, group: ActiveGroup): RunListItem[] {
  return data?.runs.filter((run) => activeGroupOf(run) === group) ?? [];
}

export function runTitle(run: RunListItem): string {
  return cleanWorkTitle(run.title) || run.conversation_name?.trim() || t("active.place.chat");
}

export function conversationName(run: RunListItem): string {
  return run.conversation_name?.trim() || t("active.place.chat");
}

export function waitingLabel(kind: RunListItem["waiting_kind"]): string {
  if (kind === "approval") return t("active.wait.approval");
  if (kind === "question") return t("active.wait.question");
  if (kind === "credential") return t("active.wait.credential");
  if (kind === "control") return t("active.wait.control");
  return "";
}

export function waitingIcon(kind: RunListItem["waiting_kind"]): IconName {
  if (kind === "question") return "message";
  if (kind === "credential") return "key";
  if (kind === "control") return "monitor";
  return "shield";
}

export function stepLabel(run: RunListItem): string {
  const label = run.current_step_label?.trim();
  if (label) return label;
  if (run.current_step_kind === "command") return t("active.step.command");
  if (run.current_step_kind === "browsing") return t("active.step.browsing");
  if (run.current_step_kind === "editing") return t("active.step.editing");
  return t("active.step.thinking");
}

export function queueDetail(run: RunListItem): { icon?: IconName; text: string } {
  if (run.queue_reason === "slot") {
    return { text: `#${run.position ?? 1}` };
  }
  if (run.queue_reason === "prior_turn") {
    return { text: t("active.queue.prior") };
  }
  if (run.queue_reason === "recovering") {
    return { icon: "repeat", text: t("active.queue.recovering") };
  }
  if (run.queue_reason === "computer_offline") {
    return {
      icon: "monitor",
      text: t("active.queue.offline", { computer: run.computer_name ?? "" }).trim(),
    };
  }
  if (run.status === "queued") return { text: `#${run.position ?? 1}` };
  return { text: "" };
}

export function originTag(run: RunListItem): { icon: IconName; label: string } | null {
  if (run.origin === "automation") {
    return { icon: "routine", label: t("active.origin.auto") };
  }
  if (run.origin === "process_event") {
    return { icon: "terminal", label: t("active.origin.process") };
  }
  return null;
}

export function shortDuration(milliseconds: number | undefined): string {
  if (milliseconds === undefined || !Number.isFinite(milliseconds)) return "";
  const seconds = Math.max(0, Math.round(milliseconds / 1000));
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3_600) return `${Math.floor(seconds / 60)}m`;
  return `${Math.floor(seconds / 3_600)}h`;
}

export function runDurationMs(run: RunListItem, now: number): number | undefined {
  if (run.status === "succeeded" || run.status === "failed" || run.status === "cancelled") {
    return run.duration_ms;
  }
  const start = run.started_at ?? run.queued_at;
  if (!start) return run.duration_ms;
  const parsed = Date.parse(start);
  if (Number.isNaN(parsed)) return run.duration_ms;
  return Math.max(0, now - parsed);
}

export function resultKindOf(run: RunListItem): "completed" | "failed" | "stopped" | "canceled" {
  if (run.status === "failed") return "failed";
  if (run.status === "cancelled") {
    return run.started_at ? "stopped" : "canceled";
  }
  return "completed";
}

export function resultLabelOf(kind: ReturnType<typeof resultKindOf>): string {
  if (kind === "failed") return t("active.result.failed");
  if (kind === "stopped") return t("active.result.stopped");
  if (kind === "canceled") return t("active.result.canceled");
  return t("active.result.completed");
}

export function resultIconOf(kind: ReturnType<typeof resultKindOf>): IconName {
  if (kind === "failed") return "alert";
  return kind === "completed" ? "check" : "minus";
}

export function canAdjustLimit(
  data: BotActiveRunsResult | null,
  isAdmin: boolean,
  offline: boolean,
): boolean {
  if (data === null || !isAdmin || offline) return false;
  const counts = activeCounts(data);
  return counts.full && counts.queued > 0;
}

function validActiveResult(value: unknown): value is BotActiveRunsResult {
  if (typeof value !== "object" || value === null) return false;
  const record = value as Record<string, unknown>;
  return (
    typeof record.bot === "string" &&
    typeof record.executing_main === "number" &&
    typeof record.max_concurrent_runs_per_bot === "number" &&
    typeof record.queued_main === "number" &&
    typeof record.waiting_main === "number" &&
    typeof record.opaque_busy_count === "number" &&
    Array.isArray(record.runs)
  );
}

// One live active-work read per Bot, refreshed by the record's own Run ticks
// and by reconnect/foreground reconciliation. A malformed or failed answer
// keeps the last good snapshot instead of inventing an empty Bot.
export function createActiveWorkController(options: {
  commands: Commands;
  botId: Accessor<string | null>;
  tick?: Accessor<number>;
  uncertain?: Accessor<boolean>;
}): ActiveWorkController {
  const [data, setData] = createSignal<BotActiveRunsResult | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const hidden = new Map<string, RunListItem>();
  let generation = 0;
  let scheduled = false;
  let disposed = false;
  let currentBot: string | null = null;

  function applyHidden(result: BotActiveRunsResult): BotActiveRunsResult {
    const present = new Set(result.runs.map((run) => run.run));
    for (const id of [...hidden.keys()]) {
      if (!present.has(id)) hidden.delete(id);
    }
    if (hidden.size === 0) return result;
    let waiting = result.waiting_main;
    let queued = result.queued_main;
    let executing = result.executing_main;
    const runs = result.runs.filter((run) => {
      if (!hidden.has(run.run)) return true;
      const group = activeGroupOf(run);
      if (group === "waiting") waiting = Math.max(0, waiting - 1);
      else if (group === "queued") queued = Math.max(0, queued - 1);
      else executing = Math.max(0, executing - 1);
      return false;
    });
    return {
      ...result,
      runs,
      waiting_main: waiting,
      queued_main: queued,
      executing_main: executing,
    };
  }

  async function load(bot: string): Promise<void> {
    const gen = ++generation;
    setLoading(true);
    setError(null);
    try {
      const answer = await options.commands.command("bot_active_runs", { bot });
      if (disposed || gen !== generation) return;
      if (validActiveResult(answer)) {
        setData(applyHidden(answer));
      }
    } catch {
      if (disposed || gen !== generation) return;
      setError("failed");
    } finally {
      if (!disposed && gen === generation) setLoading(false);
    }
  }

  function schedule(bot: string): void {
    if (disposed || scheduled) return;
    scheduled = true;
    queueMicrotask(() => {
      scheduled = false;
      if (!disposed && currentBot === bot) void load(bot);
    });
  }

  const tick = () => options.tick?.() ?? 0;
  const uncertain = () => options.uncertain?.() ?? false;
  let lastTick: number | undefined;
  let wasUncertain = false;

  createEffect(
    () => [options.botId(), tick(), uncertain()] as const,
    ([bot, currentTick, isUncertain]) => {
      if (bot !== currentBot) {
        currentBot = bot;
        lastTick = currentTick;
        wasUncertain = isUncertain;
        generation++;
        hidden.clear();
        setData(null);
        setLoading(false);
        setError(null);
        if (bot !== null && !isUncertain) schedule(bot);
        return;
      }
      if (bot === null) return;
      const tickChanged = lastTick !== undefined && currentTick !== lastTick;
      lastTick = currentTick;
      const reconnected = wasUncertain && !isUncertain;
      wasUncertain = isUncertain;
      if (isUncertain) return;
      if (tickChanged || reconnected) schedule(bot);
    },
  );

  const onVisible = () => {
    if (
      typeof document !== "undefined" &&
      document.visibilityState === "visible" &&
      currentBot !== null &&
      !uncertain()
    ) {
      schedule(currentBot);
    }
  };
  const onFocus = () => {
    if (currentBot !== null && !uncertain()) schedule(currentBot);
  };
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisible);
  }
  if (typeof window !== "undefined") {
    window.addEventListener("focus", onFocus);
  }
  onCleanup(() => {
    disposed = true;
    generation++;
    if (typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", onVisible);
    }
    if (typeof window !== "undefined") {
      window.removeEventListener("focus", onFocus);
    }
  });

  function removeRun(run: RunListItem): void {
    hidden.set(run.run, run);
    const current = data();
    if (current !== null) setData(applyHidden(current));
    if (currentBot !== null) void load(currentBot);
  }

  return {
    data,
    loading,
    error,
    refresh: () => {
      if (currentBot === null) return Promise.resolve();
      return load(currentBot);
    },
    removeRun,
  };
}
