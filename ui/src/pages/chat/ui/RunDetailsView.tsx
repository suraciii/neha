// One Run as a quiet card over the mounted Chat: a pure, fixed-height reading
// list of Steps, Thinking lines, web activity, and tool calls. Every row opens
// the shared detail card; the list itself never expands or changes height.

import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { FileLightbox, type FileLightboxImage } from "@/entities/file";
import type {
  ApprovalCard,
  Commands,
  Computer,
  ProviderScope,
  RunItemDetailResult,
  RunStatus,
  RunTrace,
  RunTraceResult,
  TraceAction,
  TraceDirection,
  TraceStep,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { computerNameOf } from "@/shared/lib/computers";
import {
  budgetFailureCopy,
  failureCodeOf,
  failureKey,
  failureLooksLikeLostComputer,
  failureLooksLikeModel,
  failureLooksLikeQueueExhausted,
  failureLooksLikeWakeTimeout,
  isRestartRecoveredError,
  quotaFailureKey,
  quotaFailureOf,
} from "@/shared/lib/errors";
import {
  byteSize,
  cacheHitPercent,
  cleanWorkTitle,
  compactTokens,
  dateTimeLabel,
  dayLabel,
  durationLabel,
  isToday,
  timeOfDay,
} from "@/shared/lib/format";
import { createNarrowViewport } from "@/shared/lib/interaction";
import { webActionSources, webActivityTarget, webSourcesOf } from "@/shared/lib/tools";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import RunStatusMark, { type RunMarkStatus } from "@/shared/ui/RunStatusMark";
import { LoadingState } from "@/shared/ui/Spinner";
import { CodingConversationView } from "@/widgets/background-processes";
import { runAlreadySettled } from "../model/runRuntime";
import RunDetailSheet, {
  type DetailTarget,
  type ProcessConversationTarget,
} from "./RunDetailSheet";
import {
  actionErrorLine,
  actionHeadline,
  actionStatusLabel,
  approvalTargetText,
} from "./runDetailText";
import {
  type actionRowStatus,
  buildTraceRows,
  contentSteps,
  reasoningPreview,
} from "./runTraceSlice";
import "./RunDetailsView.css";

interface RunDetailsViewProps {
  run: string;
  // The action a live row asked to land on. Absent when the reader opens the
  // Run from its start.
  focusAction?: string | null;
  commands: Commands;
  // Dismisses the whole card. Escape, the scrim, and Close all take this path.
  onClose: () => void;
  // Returns from a child Run to the parent card; absent when this is the root.
  onBack?: () => void;
  hasParent?: boolean;
  // The parent card's body scroll recorded before a child Run opened over it.
  initialScrollTop?: number | null;
  onOpenRun?: (run: string, trigger: HTMLElement, focusAction?: string) => void;
  // Opens Settings → Models. A Run that failed on a Model or Provider uses it
  // to reach the place its Provider is repaired.
  onOpenSettingsModels?: (model?: string, scope?: ProviderScope) => void;
  // The Bots the Space knows, so the meta line names the Bot that ran it.
  bots?: { id: string; name: string; computer?: string | null }[];
  // The Computers the Chat knows, so each Action row names the machine it ran
  // on. Without one of these sources no row gains a label: an older page keeps
  // the reader it had.
  computers?: Computer[];
  computerNames?: Record<string, string>;
  // Whether the signed-in reader administers this Space, so quota failure copy
  // points admins to settings instead of asking another admin.
  viewerIsAdmin?: boolean;
}

const PAGE_SIZE = 20;

function runStatusLabel(status: RunStatus): string {
  if (status === "queued") return t("runDetails.status.queued");
  if (status === "running") return t("runDetails.status.running");
  if (status === "waiting") return t("runDetails.status.waiting");
  if (status === "succeeded") return t("runDetails.status.succeeded");
  if (status === "failed") return t("runDetails.status.failed");
  return t("runDetails.status.cancelled");
}

function firstStep(steps: TraceStep[]): number | undefined {
  return steps.reduce<number | undefined>((first, step) => {
    if (first === undefined || step.step < first) return step.step;
    return first;
  }, undefined);
}

function lastStep(steps: TraceStep[]): number | undefined {
  return steps.reduce<number | undefined>((last, step) => {
    if (last === undefined || step.step > last) return step.step;
    return last;
  }, undefined);
}

function uniqueActions(actions: TraceAction[]): TraceAction[] {
  const seen = new Set<string>();
  return actions.filter((action) => {
    if (seen.has(action.action)) return false;
    seen.add(action.action);
    return true;
  });
}

function findAction(trace: RunTraceResult, action: string): TraceAction | undefined {
  for (const step of trace.steps) {
    for (const candidate of step.actions) {
      if (candidate.action === action) return candidate;
    }
  }
  return undefined;
}

function stepOfAction(trace: RunTraceResult, action: string): number | null {
  for (const step of trace.steps) {
    for (const candidate of step.actions) {
      if (candidate.action === action) return step.step;
    }
  }
  return null;
}

type ActionOrderRequest = Pick<RunTrace, "step_cursor" | "action_cursor">;

function actionOrderKey(step: number, action: string): string {
  return `${step}\u0000${action}`;
}

// Records where each loaded call sits inside its Step. A page that re-reads a
// Step from the other edge can overlap calls the trace already holds; the
// ordinal lets the merge put both slices back in the server's order.
function recordActionOrder(
  order: Map<string, number>,
  result: RunTraceResult,
  direction: TraceDirection,
  request: ActionOrderRequest,
): void {
  for (const step of result.steps) {
    if (step.actions.length === 0) continue;
    let start: number;
    if (direction === "forward") {
      start =
        request.step_cursor !== undefined && step.step === request.step_cursor
          ? (request.action_cursor ?? 0)
          : 0;
    } else if (request.action_cursor !== undefined && step.step === request.step_cursor) {
      start = Math.max(0, request.action_cursor - step.actions.length);
    } else {
      // A backward page that cuts a Step keeps its newest calls, so the Step's
      // omitted count is where the loaded slice begins.
      start = step.omitted_actions;
    }
    step.actions.forEach((entry, offset) => {
      const key = actionOrderKey(step.step, entry.action);
      if (!order.has(key)) order.set(key, start + offset);
    });
  }
}

// A page may repeat the Step whose action cursor it continued. Keep one Step,
// put its calls in chronological order, and count only the calls neither page
// loaded as omitted.
function mergeSteps(
  current: TraceStep[],
  incoming: TraceStep[],
  direction: TraceDirection,
  order: ReadonlyMap<string, number>,
): TraceStep[] {
  const merged = new Map<number, TraceStep>();
  for (const step of current) merged.set(step.step, step);
  for (const step of incoming) {
    const existing = merged.get(step.step);
    if (!existing) {
      merged.set(step.step, step);
      continue;
    }
    const deduped =
      direction === "backward"
        ? uniqueActions([...step.actions, ...existing.actions])
        : uniqueActions([...existing.actions, ...step.actions]);
    const allOrdered =
      order.size > 0 &&
      deduped.every((entry) => order.has(actionOrderKey(step.step, entry.action)));
    const actions = allOrdered
      ? [...deduped].sort(
          (left, right) =>
            (order.get(actionOrderKey(step.step, left.action)) ?? 0) -
            (order.get(actionOrderKey(step.step, right.action)) ?? 0),
        )
      : deduped;
    // The Step's full call count is knowable from either page: the calls the
    // page included plus those it omitted. A merged Step omits only the calls
    // neither side loaded.
    const total = Math.max(
      existing.actions.length + existing.omitted_actions,
      step.actions.length + step.omitted_actions,
    );
    merged.set(step.step, {
      ...existing,
      actions,
      omitted_actions: Math.max(0, total - actions.length),
      usage: step.usage ?? existing.usage,
      reasoning: step.reasoning ?? existing.reasoning,
      ...(step.web_activities !== undefined && step.web_activities.length > 0
        ? { web_activities: step.web_activities }
        : {}),
    });
  }
  return [...merged.values()].sort((left, right) => left.step - right.step);
}

function mergeTrace(
  current: RunTraceResult,
  incoming: RunTraceResult,
  direction: TraceDirection,
  order: ReadonlyMap<string, number>,
): RunTraceResult {
  // A page read toward one edge still reports work on the other edge. That
  // work is already loaded, so only the edge the page extended decides its
  // button; otherwise the two buttons recreate each other forever.
  return {
    ...incoming,
    steps: mergeSteps(current.steps, incoming.steps, direction, order),
    has_earlier: direction === "backward" ? incoming.has_earlier : current.has_earlier,
    has_later:
      direction === "forward"
        ? incoming.has_later || incoming.next_action_cursor !== undefined
        : current.has_later,
  };
}

function actionSuffix(action: TraceAction): string {
  const parts: string[] = [];
  const sources =
    action.output.inlined && action.output.text
      ? webActionSources(action.tool, action.server, action.output.text)
      : [];
  if (sources.length > 0) {
    parts.push(
      t(sources.length === 1 ? "chat.activity.hint.sources.one" : "chat.activity.hint.sources", {
        count: sources.length,
      }),
    );
  } else if (action.output.bytes > 0) {
    parts.push(byteSize(action.output.bytes));
  }
  return parts.join(" · ");
}

function stepSummary(step: TraceStep): string {
  const usage = step.usage;
  if (!usage) return "";
  const parts: string[] = [];
  const input = usage.uncached_input + usage.cache_read + usage.cache_write;
  if (input > 0) parts.push(t("runDetails.stepSummaryIn", { tokens: compactTokens(input) }));
  if (usage.output > 0) {
    parts.push(t("runDetails.stepSummaryOut", { tokens: compactTokens(usage.output) }));
  }
  return parts.join(" · ");
}

function sameDetailTarget(current: DetailTarget | null, next: DetailTarget): boolean {
  if (current === null || current.kind !== next.kind) return false;
  if (current.kind === "action" && next.kind === "action") {
    return current.step === next.step && current.action.action === next.action.action;
  }
  if (current.kind === "reasoning" && next.kind === "reasoning") {
    return current.step === next.step;
  }
  if (current.kind === "web" && next.kind === "web") {
    return current.step === next.step && current.index === next.index;
  }
  if (current.kind === "approval" && next.kind === "approval") {
    return current.approval === next.approval;
  }
  return current.kind === "usage";
}

function glanceCallsText(trace: RunTraceResult): string {
  const calls = trace.run.action_count ?? 0;
  if ((trace.step_count ?? 0) <= 0) {
    return t(calls === 1 ? "runDetails.calls.one" : "runDetails.calls", { count: calls });
  }
  const steps = trace.step_count;
  return `${t(steps === 1 ? "runDetails.glanceStepCount.one" : "runDetails.glanceStepCount", {
    count: steps,
  })} · ${t(calls === 1 ? "runDetails.glanceCallCount.one" : "runDetails.glanceCallCount", {
    count: calls,
  })}`;
}

function glanceCallsLabel(trace: RunTraceResult): string {
  return t(
    (trace.step_count ?? 0) > 0 ? "runDetails.glanceStepsAndCalls" : "runDetails.glanceCalls",
  );
}

export default function RunDetailsView(props: RunDetailsViewProps) {
  const titleId = createUniqueId();
  const narrow = createNarrowViewport();
  const [clock, setClock] = createSignal(Date.now());
  const [trace, setTrace] = createSignal<RunTraceResult | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [pageError, setPageError] = createSignal(false);
  const [paging, setPaging] = createSignal<"earlier" | "later" | null>(null);
  const [earlierActionCursor, setEarlierActionCursor] = createSignal<number | undefined>();
  const [laterActionCursor, setLaterActionCursor] = createSignal<number | undefined>();
  const [lightbox, setLightbox] = createSignal<{
    images: FileLightboxImage[];
    index: number;
  } | null>(null);
  const [stopping, setStopping] = createSignal(false);
  const [stopError, setStopError] = createSignal(false);
  const [conversation, setConversation] = createSignal<{
    target: ProcessConversationTarget;
    replaceHistory: boolean;
  } | null>(null);
  const [activeSheet, setActiveSheet] = createSignal<{
    target: DetailTarget;
    replaceHistory: boolean;
  } | null>(null);
  const [approvalCard, setApprovalCard] = createSignal<ApprovalCard | null>(null);

  let body: HTMLDivElement | undefined;
  let restoredScroll = false;
  let backButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let openerRow: HTMLElement | undefined;
  let sheetStepBack: (() => boolean) | undefined;
  let reusableSheetStep = false;
  let generation = 0;
  let approvalGeneration = 0;
  const actionOrder = new Map<string, number>();
  const detailCache = new Map<string, RunItemDetailResult>();
  const processCache = new Map<string, ProcessConversationTarget["item"] | null>();
  // The last loaded Step whose newer calls may still be unloaded: a backward
  // tail that cut the Step leaves omitted_actions > 0, so the next forward
  // read starts from that Step instead of jumping past it.
  let laterProbeStep: number | null = null;
  // The Step a forward action cursor continues inside.
  let laterCursorStep: number | null = null;

  function resetForRun() {
    setTrace(null);
    setPageError(false);
    setPaging(null);
    setEarlierActionCursor(undefined);
    setLaterActionCursor(undefined);
    setLightbox(null);
    setStopping(false);
    setStopError(false);
    setConversation(null);
    setActiveSheet(null);
    setApprovalCard(null);
    actionOrder.clear();
    detailCache.clear();
    processCache.clear();
    openerRow = undefined;
    sheetStepBack = undefined;
    laterProbeStep = null;
    laterCursorStep = null;
  }

  // A live row that asked for one action: read back as far as the action
  // lives, and return its step and action so the caller can scroll to it and
  // open its detail card once the list has rendered.
  async function locateFocus(
    gen: number,
    focus: string,
    initial: RunTraceResult,
  ): Promise<{ step: number; action: TraceAction } | null> {
    let current = initial;
    let earlierCursor = initial.next_action_cursor;
    const seen = new Set<string>();
    while (findAction(current, focus) === undefined) {
      if (gen !== generation) return null;
      const edge = firstStep(current.steps);
      if (edge === undefined) break;
      if (earlierCursor === undefined && !current.has_earlier) break;
      const stepCursor = earlierCursor === undefined ? edge - 1 : edge;
      const key = `${stepCursor}:${earlierCursor ?? ""}`;
      if (seen.has(key)) break;
      seen.add(key);
      const requestActionCursor = earlierCursor;
      setPaging("earlier");
      try {
        const next = await props.commands.command("run_trace", {
          run: props.run,
          step_cursor: stepCursor,
          ...(requestActionCursor === undefined ? {} : { action_cursor: requestActionCursor }),
          direction: "backward",
          limit: PAGE_SIZE,
        });
        if (gen !== generation) return null;
        recordActionOrder(actionOrder, next, "backward", {
          step_cursor: stepCursor,
          ...(requestActionCursor === undefined ? {} : { action_cursor: requestActionCursor }),
        });
        current = mergeTrace(current, next, "backward", actionOrder);
        earlierCursor = next.next_action_cursor;
        setTrace(current);
        setEarlierActionCursor(next.next_action_cursor);
      } catch {
        if (gen === generation) setPageError(true);
        break;
      } finally {
        if (gen === generation) setPaging(null);
      }
    }
    if (gen !== generation) return null;
    const found = findAction(current, focus);
    if (found === undefined) return null;
    const step = stepOfAction(current, focus);
    if (step === null) return null;
    return { step, action: found };
  }

  function hasRecordedSheetStep(): boolean {
    return untrack(
      () =>
        activeSheet() !== null &&
        narrow() &&
        (history.state as { nehaRunDetailSheet?: unknown } | null)?.nehaRunDetailSheet === true,
    );
  }

  function consumeSheetReplaceHistory(): boolean {
    const replaceHistory = reusableSheetStep || hasRecordedSheetStep();
    reusableSheetStep = false;
    return replaceHistory;
  }

  async function loadInitial(run = props.run, focus = props.focusAction?.trim() || null) {
    const gen = ++generation;
    if (hasRecordedSheetStep()) reusableSheetStep = true;
    resetForRun();
    setLoading(true);
    let focused: { step: number; action: TraceAction } | null = null;
    try {
      const next = await props.commands.command("run_trace", {
        run,
        direction: "backward",
        limit: PAGE_SIZE,
      });
      if (gen !== generation) return;
      recordActionOrder(actionOrder, next, "backward", {});
      setTrace(next);
      setEarlierActionCursor(next.next_action_cursor);
      setLaterActionCursor(undefined);
      laterCursorStep = null;
      const edgeStep = next.steps.reduce<TraceStep | undefined>(
        (last, item) => (last === undefined || item.step > last.step ? item : last),
        undefined,
      );
      laterProbeStep =
        next.has_later && edgeStep !== undefined && edgeStep.omitted_actions > 0
          ? edgeStep.step
          : null;
      if (focus !== null) focused = await locateFocus(gen, focus, next);
    } catch {
      if (gen !== generation) return;
    } finally {
      if (gen === generation) setLoading(false);
    }
    if (gen === generation && focused !== null) {
      const target = focused;
      queueMicrotask(() => {
        if (gen !== generation) return;
        const row = [...(body?.querySelectorAll<HTMLElement>("[data-action]") ?? [])].find(
          (element) => element.dataset.action === target.action.action,
        );
        if (row) {
          openerRow = row.querySelector<HTMLElement>("button") ?? row;
          if (typeof row.scrollIntoView === "function") row.scrollIntoView({ block: "nearest" });
          else if (body) body.scrollTop = Math.max(0, row.offsetTop - body.offsetTop);
        }
        setActiveSheet({
          target: { kind: "action", step: target.step, action: target.action },
          replaceHistory: consumeSheetReplaceHistory(),
        });
      });
    }
  }

  createEffect(
    () => ({
      run: props.run,
      focusAction: props.focusAction?.trim() || null,
      commands: props.commands,
    }),
    ({ run, focusAction }) => {
      void loadInitial(run, focusAction);
    },
  );

  // Stepping back from a child Run remounts this card: put the body back where
  // the reader left it once the parent trace has rendered.
  createEffect(
    () => ({
      ready: !loading() && trace() !== null,
      target: props.initialScrollTop ?? null,
    }),
    ({ ready, target }) => {
      if (restoredScroll || !ready || target === null) return;
      restoredScroll = true;
      queueMicrotask(() => {
        if (!body?.isConnected) return;
        body.scrollTop = Math.max(0, target);
      });
    },
  );

  // The pending approval row names the approval the Run waits on. The card is
  // read quietly; a failed or missing answer leaves the row with its label.
  createEffect(
    () => trace()?.approval?.trim() || null,
    (approval) => {
      approvalGeneration += 1;
      if (!approval) {
        setApprovalCard(null);
        return;
      }
      const gen = approvalGeneration;
      void props.commands
        .command("approval_list", {})
        .then((cards) => {
          if (gen !== approvalGeneration) return;
          const found = Array.isArray(cards)
            ? (cards.find((card) => card.approval === approval) ?? null)
            : null;
          setApprovalCard(found);
        })
        .catch(() => {
          if (gen === approvalGeneration) setApprovalCard(null);
        });
    },
  );

  type ScrollAnchor = { kind: "action" | "step"; value: string; offset: number };

  function captureAnchor(): ScrollAnchor | null {
    const panel = body;
    if (!panel) return null;
    const bounds = panel.getBoundingClientRect();
    // A Step contains its actions, so its wrapper's top starts above the
    // viewport even when a visible action is what the reader looks at. Anchor
    // on a Step's separator or on an action, whichever is the first on screen.
    const candidates = [
      ...panel.querySelectorAll<HTMLElement>("[data-action], .run-details__step-sep"),
    ].flatMap<{ element: HTMLElement; kind: "action" | "step"; value: string }>((element) => {
      if (element.dataset.action !== undefined) {
        return [{ element, kind: "action", value: element.dataset.action }];
      }
      if (element.dataset.stepTitle !== undefined) {
        return [{ element, kind: "step", value: element.dataset.stepTitle }];
      }
      return [];
    });
    const first = candidates.find((candidate) => {
      const rect = candidate.element.getBoundingClientRect();
      return rect.bottom > bounds.top && rect.top < bounds.bottom;
    });
    if (!first) return null;
    return {
      kind: first.kind,
      value: first.value,
      offset: first.element.getBoundingClientRect().top - bounds.top,
    };
  }

  function restoreAnchor(anchor: ScrollAnchor | null) {
    if (!anchor) return;
    queueMicrotask(() => {
      const panel = body;
      if (!panel) return;
      const target =
        anchor.kind === "action"
          ? [...panel.querySelectorAll<HTMLElement>("[data-action]")].find(
              (element) => element.dataset.action === anchor.value,
            )
          : [...panel.querySelectorAll<HTMLElement>(".run-details__step-sep")].find(
              (element) => element.dataset.stepTitle === anchor.value,
            );
      if (!target) return;
      const nextOffset = target.getBoundingClientRect().top - panel.getBoundingClientRect().top;
      panel.scrollTop += nextOffset - anchor.offset;
    });
  }

  async function loadPage(direction: TraceDirection) {
    const current = trace();
    if (!current || paging() !== null) return;
    const earlier = direction === "backward";
    const edge = earlier ? firstStep(current.steps) : lastStep(current.steps);
    if (edge === undefined) return;
    let stepCursor: number;
    let actionCursor: number | undefined;
    if (earlier) {
      actionCursor = earlierActionCursor();
      if (actionCursor === undefined && !current.has_earlier) return;
      // A wire page includes its step cursor. After the edge Step's calls are
      // complete, the next page starts beyond it, not on it again.
      stepCursor = actionCursor === undefined ? edge - 1 : edge;
    } else {
      const laterCursor = laterActionCursor();
      if (laterCursor !== undefined) {
        actionCursor = laterCursor;
        stepCursor = laterCursorStep ?? edge;
      } else if (laterProbeStep !== null && current.has_later) {
        // A backward tail that cut the newest Step still has newer calls in
        // that Step: read it from its first call before moving past it.
        stepCursor = laterProbeStep;
      } else {
        if (!current.has_later) return;
        stepCursor = edge + 1;
      }
    }

    const gen = generation;
    const anchor = earlier ? captureAnchor() : null;
    setPaging(earlier ? "earlier" : "later");
    setPageError(false);
    try {
      const next = await props.commands.command("run_trace", {
        run: props.run,
        step_cursor: stepCursor,
        ...(actionCursor === undefined ? {} : { action_cursor: actionCursor }),
        direction,
        limit: PAGE_SIZE,
      });
      if (gen !== generation) return;
      recordActionOrder(actionOrder, next, direction, {
        step_cursor: stepCursor,
        ...(actionCursor === undefined ? {} : { action_cursor: actionCursor }),
      });
      setTrace((known) => (known ? mergeTrace(known, next, direction, actionOrder) : next));
      if (earlier) {
        setEarlierActionCursor(next.next_action_cursor);
        restoreAnchor(anchor);
      } else if (next.next_action_cursor !== undefined) {
        setLaterActionCursor(next.next_action_cursor);
        laterCursorStep = lastStep(next.steps) ?? stepCursor;
        laterProbeStep = null;
      } else {
        setLaterActionCursor(undefined);
        laterCursorStep = null;
        laterProbeStep = null;
      }
    } catch {
      if (gen === generation) setPageError(true);
    } finally {
      if (gen === generation) setPaging(null);
    }
  }

  async function stopRun() {
    if (stopping()) return;
    const run = props.run;
    const gen = generation;
    setStopping(true);
    setStopError(false);
    try {
      const answer = await props.commands.command("run_stop", { run });
      if (gen !== generation) return;
      setTrace((current) =>
        current ? { ...current, run: { ...current.run, status: answer.status } } : current,
      );
    } catch (reason) {
      if (gen !== generation) return;
      if (runAlreadySettled(reason)) {
        void loadInitial(run, props.focusAction?.trim() || null);
        return;
      }
      setStopError(true);
    } finally {
      if (gen === generation) setStopping(false);
    }
  }

  const run = () => trace()?.run;
  const usage = () => trace()?.usage ?? null;
  const queued = () => run()?.status === "queued";
  const statusLabelFor = (status: RunStatus): string => {
    if (status === "queued") {
      const position = trace()?.position;
      if (position !== undefined) {
        return trace()?.busy_elsewhere === true
          ? t("runDetails.queued.busyElsewhere", { position })
          : t("runDetails.queued.positionOnly", { position });
      }
    }
    return runStatusLabel(status);
  };
  const stopLabel = () =>
    stopping()
      ? t(queued() ? "chat.queue.cancelling" : "chat.stopping")
      : t(queued() ? "chat.queue.cancel" : "chat.stop");
  const steps = () => contentSteps(trace()?.steps ?? []);
  const runActive = () => {
    const status = run()?.status;
    return status === "running" || status === "waiting" || status === "queued";
  };
  const canLoadEarlier = () =>
    steps().length > 0 && (trace()?.has_earlier === true || earlierActionCursor() !== undefined);
  const canLoadLater = () =>
    steps().length > 0 && (trace()?.has_later === true || laterActionCursor() !== undefined);
  const localizedRunError = (raw: string): string => {
    if (failureLooksLikeQueueExhausted(raw)) {
      return t("chat.activity.queueExhausted");
    }
    if (failureLooksLikeWakeTimeout(raw)) {
      let failedComputer: { id: string; name: string } | null = null;
      const allSteps = steps();
      for (let i = allSteps.length - 1; i >= 0 && failedComputer === null; i -= 1) {
        const stepActions = allSteps[i]?.actions ?? [];
        for (let j = stepActions.length - 1; j >= 0; j -= 1) {
          const item = stepActions[j];
          if (item && (item.status === "failed" || item.status === "timed_out")) {
            failedComputer = actionComputer(item);
            break;
          }
        }
      }
      const target = failedComputer ?? homeComputer();
      return target
        ? t("chat.activity.wakeTimeoutNamed", { computer: target.name })
        : t("chat.activity.wakeTimeout");
    }
    if (failureLooksLikeLostComputer(raw)) {
      return t("chat.activity.lostComputer");
    }
    const quota = quotaFailureOf(undefined, raw);
    if (quota !== null) {
      return t(quotaFailureKey(quota, props.viewerIsAdmin === true));
    }
    const code = failureCodeOf(undefined, raw);
    if (code === "budget_exceeded") {
      const copy = budgetFailureCopy(raw, locale(), {
        subagent: run()?.origin === "subagent",
      });
      return t(copy.key, copy.params);
    }
    return code === null ? raw : t(failureKey(code));
  };
  const emptyStepsMessage = (): string => {
    const count = trace()?.step_count ?? 0;
    if (count > 1) {
      return t("runDetails.emptyInternal", { count });
    }
    return t("runDetails.empty");
  };

  const totalTokens = (): number => {
    const current = usage();
    if (current) {
      return current.uncached_input + current.cache_read + current.cache_write + current.output;
    }
    return run()?.total_tokens ?? 0;
  };
  const cachePercentText = (): string => {
    const current = usage();
    const hit = current ? cacheHitPercent(current) : null;
    if (hit === null || hit <= 0) return "";
    const rounded = Math.round(hit);
    const percent = hit >= 100 ? "100" : rounded >= 100 ? hit.toFixed(1) : String(rounded);
    return t("runDetails.cachePercent", { percent });
  };
  const usageSummary = (): string =>
    [totalTokens() > 0 ? compactTokens(totalTokens()) : "", cachePercentText()]
      .filter((part) => part !== "")
      .join(" · ");

  const durationValue = (): string => {
    const current = run();
    if (!current) return "";
    if (current.duration_ms !== undefined && current.duration_ms !== null) {
      return durationLabel(current.duration_ms);
    }
    if (!runActive()) return "";
    const started = current.started_at?.trim() ?? "";
    if (started === "") return "";
    const timestamp = new Date(started).getTime();
    if (!Number.isFinite(timestamp)) return "";
    return durationLabel(Math.max(0, clock() - timestamp));
  };

  createEffect(
    () => ({
      active: runActive(),
      started: run()?.started_at?.trim() ?? "",
      duration: run()?.duration_ms ?? null,
    }),
    ({ active, started, duration }) => {
      if (!active || duration !== null || started === "") return;
      setClock(Date.now());
      const timer = window.setInterval(() => setClock(Date.now()), 1_000);
      return () => window.clearInterval(timer);
    },
  );

  const botName = (): string | null => {
    const current = run();
    if (!current) return null;
    const known = props.bots?.find((bot) => bot.id === current.bot);
    const name = known?.name.trim() ?? "";
    return name === "" ? null : name;
  };

  // The meta line names who and when; duration, call counts, tokens, and the
  // Model facts sit in the Glance band and subline directly below it.
  const metaFacts = (): string[] => {
    const current = run();
    if (!current) return [];
    const parts: string[] = [];
    const name = botName();
    if (name !== null) parts.push(name);
    const started = current.started_at?.trim() ?? "";
    if (started !== "") {
      if (narrow()) {
        const time = timeOfDay(started);
        if (time !== "") {
          parts.push(
            isToday(new Date(started))
              ? `${t("format.today")} ${time}`
              : `${dayLabel(started, locale())} ${time}`.trim(),
          );
        }
      } else {
        parts.push(t("runDetails.started", { time: dateTimeLabel(started) }));
      }
    }
    return parts;
  };

  const modelLine = (): string => {
    const current = run();
    if (!current) return "";
    const parts: string[] = [];
    const model = current.model?.trim() ?? "";
    if (model !== "") parts.push(model);
    const thinking = current.thinking;
    if (thinking) {
      parts.push(t("runDetails.thinkingLevel", { level: t(`level.${thinking}`) }));
    }
    return parts.join(" · ");
  };

  const homeComputer = createMemo((): { id: string; name: string } | null => {
    const botId = run()?.bot?.trim() ?? "";
    if (botId === "") return null;
    const bot = props.bots?.find((entry) => entry.id === botId);
    const id = bot?.computer?.trim() ?? "";
    if (id === "") return null;
    const name = computerNameOf(id, props.computers, props.computerNames);
    return name === null || name === "" ? null : { id, name };
  });

  const isBuiltInComputerTool = (action: TraceAction): boolean => {
    if (action.server != null) return false;
    const tool = action.tool;
    return (
      tool === "shell" ||
      tool === "read_file" ||
      tool === "write_file" ||
      tool === "edit_file" ||
      tool === "list_files" ||
      tool === "run_skill_script" ||
      tool === "screenshot" ||
      tool === "screen_act" ||
      tool.startsWith("browser_") ||
      tool.startsWith("app_") ||
      tool.startsWith("process_") ||
      tool.startsWith("document_")
    );
  };

  const hasNonHomeComputerAction = createMemo(() => {
    const homeId = homeComputer()?.id ?? null;
    return steps().some((step) =>
      step.actions.some((action) => {
        const id = action.computer?.trim() ?? "";
        return id !== "" && id !== homeId;
      }),
    );
  });

  // The Computer one call ran on, named the way the Chat names it. When a Run
  // switches between a granted Computer and the Bot's Home Computer, built-in
  // Home Computer calls (which omit `action.computer`) resolve to the Home
  // Computer so switching back from a granted machine gets its own heading.
  const actionComputer = (action: TraceAction): { id: string; name: string } | null => {
    const id = action.computer?.trim() ?? "";
    if (id !== "") {
      const name = computerNameOf(id, props.computers, props.computerNames);
      return name === null || name === "" ? null : { id, name };
    }
    if (hasNonHomeComputerAction() && isBuiltInComputerTool(action)) {
      return homeComputer();
    }
    return null;
  };

  // Contiguous calls on one Computer share one heading. The map remembers
  // whether an action opens a group and which group it belongs to; a call on
  // another machine, or one on none, closes the group and the next call on
  // that machine opens a fresh one.
  const computerGroups = createMemo(() => {
    const groups = new Map<string, { id: string; name: string; starts: boolean }>();
    let previous: string | null = null;
    let current = { id: "", name: "" };
    for (const step of steps()) {
      for (const action of step.actions) {
        const computer = actionComputer(action);
        if (computer === null) {
          previous = null;
          continue;
        }
        if (computer.id !== previous) {
          previous = computer.id;
          current = { id: computer.id, name: computer.name };
          groups.set(action.action, { ...current, starts: true });
        } else {
          groups.set(action.action, { ...current, starts: false });
        }
      }
    }
    return groups;
  });

  const approvalId = () => trace()?.approval?.trim() || null;
  const approvalRowText = (): string => {
    const card = approvalCard();
    return card ? approvalTargetText(card) : "";
  };

  function openSheet(target: DetailTarget, opener?: HTMLElement) {
    if (sameDetailTarget(activeSheet()?.target ?? null, target)) return;
    if (opener) openerRow = opener;
    setActiveSheet({ target, replaceHistory: consumeSheetReplaceHistory() });
  }

  function closeSheet() {
    reusableSheetStep = false;
    setActiveSheet(null);
  }

  function openConversation(target: ProcessConversationTarget, replaceHistory: boolean) {
    reusableSheetStep = false;
    setActiveSheet(null);
    setConversation({ target, replaceHistory });
  }

  function openApproval(approval: string) {
    reusableSheetStep = false;
    setActiveSheet(null);
    props.onClose();
    // A phone closes the Run drawer asynchronously (history.back → popstate),
    // leaving #root inert until the overlay unmounts. Wait for both before
    // focusing, otherwise focus() is silently refused.
    const deadline = Date.now() + 2_500;
    const findCard = () =>
      [...document.querySelectorAll<HTMLElement>("[data-approval]")].find(
        (element) => element.dataset.approval === approval,
      );
    const focusWhenReady = () => {
      const card = findCard();
      const drawerOpen = document.querySelector("[data-run-details]") !== null;
      const root = document.getElementById("root");
      const rootInert = root instanceof HTMLElement && root.inert;
      const inertAncestor = card !== undefined && card.closest("[inert]") !== null;
      if (card?.isConnected && !drawerOpen && !rootInert && !inertAncestor) {
        if (typeof card.scrollIntoView === "function") card.scrollIntoView({ block: "center" });
        card.focus({ preventScroll: true });
        return;
      }
      if (Date.now() < deadline) window.setTimeout(focusWhenReady, 16);
    };
    focusWhenReady();
  }

  function openImage(images: FileLightboxImage[], index: number) {
    setLightbox({ images, index });
  }

  const clearReusableSheetStep = () => {
    reusableSheetStep = false;
  };
  window.addEventListener("popstate", clearReusableSheetStep);

  onCleanup(() => {
    window.removeEventListener("popstate", clearReusableSheetStep);
    reusableSheetStep = false;
    generation += 1;
    approvalGeneration += 1;
  });

  const title = () => cleanWorkTitle(run()?.title) || t("runDetails.title");

  const actionMark = (status: ReturnType<typeof actionRowStatus>): RunMarkStatus => status;

  return (
    <>
      <DialogShell
        class="run-details"
        layerClass="run-details-layer"
        rawBody
        hideClose
        inertSiblings
        labelledBy={titleId}
        closeLabel={t("common.close")}
        data-run-details={props.run}
        title={title()}
        initialFocus={() => (props.hasParent ? backButton : closeButton) ?? closeButton}
        headerStart={
          <Show when={props.hasParent && props.onBack}>
            <IconButton
              class="run-details__back"
              data-run-details-back
              icon="chevron-left"
              label={t("common.back")}
              ref={(element) => {
                backButton = element;
              }}
              onClick={() => props.onBack?.()}
            />
          </Show>
        }
        headerContent={() => (
          <div class="run-details__titles">
            <h2 class="run-details__title" id={titleId}>
              {title()}
            </h2>
            <Show when={run()}>
              {(current) => (
                <>
                  <div class="run-details__meta-row">
                    <div class="run-details__meta">
                      <span class="run-details__meta-status">
                        <RunStatusMark status={current().status} class="run-details__run-mark" />
                        <span>{statusLabelFor(current().status)}</span>
                      </span>
                      {metaFacts().length > 0 ? "\u00a0· " : ""}
                      <For each={metaFacts()}>
                        {(part, index) => (
                          <span class="run-details__meta-text">
                            {part}
                            {index() < metaFacts().length - 1 ? "\u00a0· " : ""}
                          </span>
                        )}
                      </For>
                    </div>
                    <Show when={narrow() && runActive()}>
                      <IconButton
                        class="run-details__stop run-details__stop--inline"
                        variant="soft"
                        shape="circle"
                        icon="stop"
                        label={stopLabel()}
                        loading={stopping()}
                        disabled={stopping()}
                        onClick={() => void stopRun()}
                      />
                    </Show>
                  </div>
                  <Show when={modelLine() !== ""}>
                    <div class="run-details__model-line">{modelLine()}</div>
                  </Show>
                </>
              )}
            </Show>
          </div>
        )}
        headerActions={
          <div class="run-details__head-actions">
            <Show when={runActive() && !narrow()}>
              <IconButton
                class="run-details__stop"
                variant="soft"
                shape="circle"
                icon="stop"
                label={stopLabel()}
                loading={stopping()}
                disabled={stopping()}
                onClick={() => void stopRun()}
              />
            </Show>
            <IconButton
              class="run-details__close"
              data-run-details-close
              icon="x"
              label={t("common.close")}
              ref={(element) => {
                closeButton = element;
              }}
              onClick={props.onClose}
            />
          </div>
        }
        onClose={props.onClose}
        onBackdrop={() => {
          if (activeSheet() !== null) {
            if (sheetStepBack && !sheetStepBack()) return false;
            setActiveSheet(null);
            return false;
          }
          return true;
        }}
      >
        <div class="run-details__head-tray" data-error={stopError() ? "true" : undefined}>
          <div class="run-details__head-tray-inner">
            <Show when={stopError()}>
              <p class="run-details__stop-error" role="alert">
                {t("runDetails.stopFailed")}
              </p>
            </Show>
          </div>
        </div>

        <div class="run-details__body" ref={body}>
          <div class="run-details__column">
            <Show
              when={!loading()}
              fallback={
                <div class="run-details__page-shell">
                  <LoadingState class="run-details__state" label={t("common.loading")} />
                </div>
              }
            >
              <Show
                when={trace()}
                fallback={
                  <div class="run-details__page-shell">
                    <div class="run-details__load-error" role="alert">
                      <p>{t("runDetails.loadFailed")}</p>
                      <Button
                        variant="ghost"
                        class="run-details__retry"
                        onClick={() => void loadInitial()}
                      >
                        {t("runDetails.retry")}
                      </Button>
                    </div>
                  </div>
                }
              >
                {(shown) => (
                  <>
                    <Show
                      when={
                        durationValue() !== "" ||
                        (shown().run.action_count ?? 0) > 0 ||
                        totalTokens() > 0
                      }
                    >
                      <section
                        class="run-details__glance"
                        data-run-glance
                        aria-label={t("runDetails.glance")}
                      >
                        <Show when={durationValue() !== ""}>
                          <div class="run-details__glance-cell">
                            <span class="run-details__glance-label">
                              {t("runDetails.glanceDuration")}
                            </span>
                            <span class="run-details__glance-value">{durationValue()}</span>
                          </div>
                        </Show>
                        <Show when={(shown().run.action_count ?? 0) > 0}>
                          <div class="run-details__glance-cell">
                            <span class="run-details__glance-label">
                              {glanceCallsLabel(shown())}
                            </span>
                            <span class="run-details__glance-value">
                              {glanceCallsText(shown())}
                            </span>
                          </div>
                        </Show>
                        <Show when={totalTokens() > 0}>
                          <div class="run-details__glance-cell">
                            <span class="run-details__glance-label">
                              {t("runDetails.glanceTokens")}
                            </span>
                            <span class="run-details__glance-value">
                              {compactTokens(totalTokens())}
                            </span>
                            <Show when={cachePercentText() !== ""}>
                              <span class="run-details__glance-sub">{cachePercentText()}</span>
                            </Show>
                          </div>
                        </Show>
                      </section>
                    </Show>
                    <Show when={shown().run.error}>
                      {(error) => (
                        <>
                          <p class="run-details__run-error" role="alert">
                            <span class="run-details__run-error-label">
                              {t("runDetails.failed")}
                            </span>
                            {localizedRunError(error())}
                          </p>
                          <Show
                            when={
                              props.onOpenSettingsModels !== undefined &&
                              failureLooksLikeModel(error())
                            }
                          >
                            <Button
                              variant="quiet"
                              onClick={() =>
                                props.onOpenSettingsModels?.(
                                  shown().run.model ?? undefined,
                                  shown().run.provider_scope ?? undefined,
                                )
                              }
                            >
                              {t("runDetails.openModels")}
                            </Button>
                          </Show>
                        </>
                      )}
                    </Show>
                    <Show when={(shown().subagents?.length ?? 0) > 0}>
                      <section
                        class="run-details__subagents"
                        aria-label={t("runDetails.subagents")}
                      >
                        <h2 class="run-details__subagents-title">{t("runDetails.subagents")}</h2>
                        <For each={shown().subagents ?? []}>
                          {(child) => (
                            <Button
                              variant="ghost"
                              class="run-details__subagent"
                              data-run-details-subagent={child.run}
                              disabled={props.onOpenRun === undefined}
                              onClick={(event) => {
                                const trigger = event.currentTarget;
                                if (trigger instanceof HTMLElement) {
                                  props.onOpenRun?.(child.run, trigger);
                                }
                              }}
                            >
                              <span
                                class={`run-details__subagent-status ${
                                  child.status === "failed"
                                    ? "run-details__subagent-status--danger"
                                    : ""
                                }`}
                              >
                                {runStatusLabel(child.status)}
                              </span>
                              <span class="run-details__subagent-time">
                                {child.started_at ? dateTimeLabel(child.started_at) : "—"}
                              </span>
                              <span class="run-details__subagent-calls">
                                {t(
                                  child.action_count === 1
                                    ? "runDetails.calls.one"
                                    : "runDetails.calls",
                                  { count: child.action_count },
                                )}
                              </span>
                              <Show when={cleanWorkTitle(child.title)}>
                                {(title) => (
                                  <span class="run-details__subagent-title">{title()}</span>
                                )}
                              </Show>
                            </Button>
                          )}
                        </For>
                      </section>
                    </Show>
                    <Show when={pageError()}>
                      <p class="run-details__page-error" role="alert">
                        {t("runDetails.loadFailed")}
                      </p>
                    </Show>
                    <Show when={canLoadEarlier()}>
                      <Button
                        variant="ghost"
                        class="run-details__page"
                        disabled={paging() !== null}
                        onClick={() => void loadPage("backward")}
                      >
                        {paging() === "earlier" ? t("common.working") : t("runDetails.loadEarlier")}
                      </Button>
                    </Show>
                    <Show when={approvalId()}>
                      {(id) => (
                        <button
                          type="button"
                          class="run-details__row run-details__approval-row"
                          data-approval-row={id()}
                          onClick={(event) =>
                            openSheet({ kind: "approval", approval: id() }, event.currentTarget)
                          }
                        >
                          <span class="run-details__mark run-details__mark--danger">
                            <Icon name="alert" size="sm" />
                          </span>
                          <span class="run-details__action-text">
                            <span class="run-details__tool">{t("runDetails.approval")}</span>
                            <Show when={approvalRowText()}>
                              {(text) => (
                                <>
                                  <span class="run-details__dot" aria-hidden="true">
                                    ·
                                  </span>
                                  <span class="run-details__summary">{text()}</span>
                                </>
                              )}
                            </Show>
                          </span>
                          <span class="run-details__suffix" />
                          <Icon name="chevron-right" size="sm" class="run-details__go" />
                        </button>
                      )}
                    </Show>
                    <Show
                      when={steps().length > 0}
                      fallback={
                        <div class="run-details__page-shell">
                          <p class="run-details__state">{emptyStepsMessage()}</p>
                        </div>
                      }
                    >
                      <ol class="run-details__steps">
                        <For each={steps()}>
                          {(step) => (
                            <li class="run-details__step" data-step={step.step}>
                              <div class="run-details__step-sep" data-step-title={step.step}>
                                <span class="run-details__step-name">
                                  {t("runDetails.step", { count: step.step })}
                                </span>
                                <span class="run-details__step-line" />
                                <Show when={stepSummary(step) !== ""}>
                                  <span class="run-details__step-meta">{stepSummary(step)}</span>
                                </Show>
                              </div>
                              <ol class="run-details__actions">
                                <For each={buildTraceRows([step])}>
                                  {(row) => {
                                    if (row.kind === "step") return null;
                                    if (row.kind === "reasoning") {
                                      const reasoning = row.reasoning;
                                      const preview = () => reasoningPreview(reasoning, "").text;
                                      const suffix = () =>
                                        reasoning?.bytes && reasoning.bytes > 0
                                          ? byteSize(reasoning.bytes)
                                          : "";
                                      const content = (
                                        <>
                                          <span class="run-details__mark">
                                            <Icon name="sparkles" size="sm" />
                                          </span>
                                          <Show
                                            when={preview() !== ""}
                                            fallback={
                                              <span class="sr-only">
                                                {t("runDetails.reasoning")}
                                              </span>
                                            }
                                          >
                                            <span class="run-details__think">{preview()}</span>
                                          </Show>
                                          <span class="run-details__suffix">{suffix()}</span>
                                        </>
                                      );
                                      return (
                                        <li
                                          class="run-details__reasoning"
                                          data-reasoning={row.step}
                                        >
                                          <Show
                                            when={row.clickable}
                                            fallback={
                                              <div class="run-details__row run-details__row--static">
                                                {content}
                                              </div>
                                            }
                                          >
                                            <button
                                              type="button"
                                              class="run-details__row"
                                              onClick={(event) =>
                                                openSheet(
                                                  {
                                                    kind: "reasoning",
                                                    step: row.step,
                                                    reasoning,
                                                  },
                                                  event.currentTarget,
                                                )
                                              }
                                            >
                                              {content}
                                              <Icon
                                                name="chevron-right"
                                                size="sm"
                                                class="run-details__go"
                                              />
                                            </button>
                                          </Show>
                                        </li>
                                      );
                                    }
                                    if (row.kind === "web") {
                                      const activity = row.activity;
                                      const sources = () => webSourcesOf(activity.sources);
                                      const tool = () =>
                                        activity.kind === "search"
                                          ? t("tool.webSearch")
                                          : t("tool.webFetch");
                                      const target = () => webActivityTarget(activity);
                                      const content = (
                                        <>
                                          <span class="run-details__mark">
                                            <Icon
                                              name={activity.kind === "search" ? "search" : "globe"}
                                              size="sm"
                                            />
                                          </span>
                                          <span class="run-details__web-text">
                                            <span class="run-details__tool">{tool()}</span>
                                            <Show when={target()}>
                                              {(value) => (
                                                <>
                                                  <span class="run-details__dot" aria-hidden="true">
                                                    ·
                                                  </span>
                                                  <span class="run-details__web-target">
                                                    {value()}
                                                  </span>
                                                </>
                                              )}
                                            </Show>
                                          </span>
                                          <span class="run-details__suffix">
                                            {sources().length > 0
                                              ? t(
                                                  sources().length === 1
                                                    ? "chat.activity.hint.sources.one"
                                                    : "chat.activity.hint.sources",
                                                  { count: sources().length },
                                                )
                                              : ""}
                                          </span>
                                        </>
                                      );
                                      return (
                                        <li
                                          class="run-details__web"
                                          data-web-activity={activity.kind}
                                        >
                                          <Show
                                            when={row.clickable}
                                            fallback={
                                              <div class="run-details__row run-details__row--static">
                                                {content}
                                              </div>
                                            }
                                          >
                                            <button
                                              type="button"
                                              class="run-details__row"
                                              onClick={(event) =>
                                                openSheet(
                                                  {
                                                    kind: "web",
                                                    step: row.step,
                                                    index: row.index,
                                                    activity,
                                                  },
                                                  event.currentTarget,
                                                )
                                              }
                                            >
                                              {content}
                                              <Icon
                                                name="chevron-right"
                                                size="sm"
                                                class="run-details__go"
                                              />
                                            </button>
                                          </Show>
                                        </li>
                                      );
                                    }
                                    const action = row.action;
                                    const headline = () => actionHeadline(action);
                                    const computer = () => actionComputer(action);
                                    const errorComputerName = () =>
                                      computer()?.name ??
                                      (isBuiltInComputerTool(action)
                                        ? (homeComputer()?.name ?? null)
                                        : null);
                                    const errorLine = () =>
                                      row.status === "failed" || row.status === "timed_out"
                                        ? actionErrorLine(action, undefined, errorComputerName())
                                        : "";
                                    const restartNote = () =>
                                      row.status === "unknown" &&
                                      isRestartRecoveredError(action.error)
                                        ? t("runDetails.action.interruptedByRestart")
                                        : "";
                                    const suffix = () => actionSuffix(action);
                                    const group = () => computerGroups().get(action.action);
                                    const failed = () => errorLine() !== "";
                                    const noted = () => restartNote() !== "";
                                    return (
                                      <>
                                        <Show when={group()}>
                                          {(entry) => (
                                            <Show when={entry().starts}>
                                              <li
                                                class="run-details__computer-group"
                                                data-computer={entry().id}
                                                role="presentation"
                                              >
                                                <Icon name="monitor" size="sm" />
                                                <span class="run-details__computer-heading">
                                                  {t("runDetails.computerGroup", {
                                                    computer: entry().name,
                                                  })}
                                                </span>
                                              </li>
                                            </Show>
                                          )}
                                        </Show>
                                        <li class="run-details__action" data-action={action.action}>
                                          <button
                                            type="button"
                                            class={`run-details__row ${
                                              failed()
                                                ? "run-details__row--error"
                                                : noted()
                                                  ? "run-details__row--noted"
                                                  : ""
                                            }`}
                                            onClick={(event) =>
                                              openSheet(
                                                {
                                                  kind: "action",
                                                  step: row.step,
                                                  action,
                                                  computerName: errorComputerName(),
                                                },
                                                event.currentTarget,
                                              )
                                            }
                                          >
                                            <RunStatusMark
                                              status={actionMark(row.status)}
                                              class="run-details__action-mark"
                                            />
                                            <span
                                              class={`run-details__action-main ${
                                                failed() || noted()
                                                  ? "run-details__action-main--stack"
                                                  : ""
                                              }`}
                                            >
                                              <span class="run-details__action-text">
                                                <Show when={headline().lead}>
                                                  {(lead) => (
                                                    <span class="run-details__tool">{lead()}</span>
                                                  )}
                                                </Show>
                                                <Show when={headline().body}>
                                                  {(body) => (
                                                    <>
                                                      <Show when={headline().lead}>
                                                        <span
                                                          class="run-details__dot"
                                                          aria-hidden="true"
                                                        >
                                                          ·
                                                        </span>
                                                      </Show>
                                                      <span class="run-details__summary">
                                                        {body()}
                                                      </span>
                                                    </>
                                                  )}
                                                </Show>
                                                <Show when={failed() ? null : headline().hint}>
                                                  {(hint) => (
                                                    <>
                                                      <Show
                                                        when={headline().lead || headline().body}
                                                      >
                                                        <span
                                                          class="run-details__dot"
                                                          aria-hidden="true"
                                                        >
                                                          ·
                                                        </span>
                                                      </Show>
                                                      <span class="run-details__hint">
                                                        {hint()}
                                                      </span>
                                                    </>
                                                  )}
                                                </Show>
                                              </span>
                                              <Show when={failed()}>
                                                <span class="run-details__error-line">
                                                  {errorLine()}
                                                </span>
                                              </Show>
                                              <Show when={noted()}>
                                                <span class="run-details__note-line">
                                                  {restartNote()}
                                                </span>
                                              </Show>
                                            </span>
                                            <Show when={computer()}>
                                              {(entry) => (
                                                <span class="run-details__computer-sr sr-only">
                                                  {t("runDetails.computerGroup", {
                                                    computer: entry().name,
                                                  })}
                                                </span>
                                              )}
                                            </Show>
                                            <span class="run-details__status sr-only">
                                              {actionStatusLabel(action)}
                                            </span>
                                            <span class="run-details__suffix">{suffix()}</span>
                                            <Icon
                                              name="chevron-right"
                                              size="sm"
                                              class="run-details__go"
                                            />
                                          </button>
                                        </li>
                                      </>
                                    );
                                  }}
                                </For>
                              </ol>
                            </li>
                          )}
                        </For>
                      </ol>
                    </Show>
                    <Show when={canLoadLater()}>
                      <Button
                        variant="ghost"
                        class="run-details__page"
                        disabled={paging() !== null}
                        onClick={() => void loadPage("forward")}
                      >
                        {paging() === "later" ? t("common.working") : t("runDetails.loadLater")}
                      </Button>
                    </Show>
                    <button
                      type="button"
                      class="run-details__row run-details__usage-entry"
                      data-usage-entry
                      onClick={(event) => openSheet({ kind: "usage" }, event.currentTarget)}
                    >
                      <span class="run-details__mark">
                        <Icon name="gear" size="sm" />
                      </span>
                      <span class="run-details__action-text">
                        <span class="run-details__tool">{t("runDetails.usage")}</span>
                        <Show when={usageSummary()}>
                          {(summary) => (
                            <>
                              <span class="run-details__dot" aria-hidden="true">
                                ·
                              </span>
                              <span class="run-details__usage-summary">{summary()}</span>
                            </>
                          )}
                        </Show>
                      </span>
                      <span class="run-details__suffix" />
                      <Icon name="chevron-right" size="sm" class="run-details__go" />
                    </button>
                  </>
                )}
              </Show>
            </Show>
          </div>
        </div>
      </DialogShell>
      <Show when={activeSheet()} keyed>
        {(sheet) => (
          <Show when={trace()}>
            {(shown) => (
              <RunDetailSheet
                run={props.run}
                commands={props.commands}
                target={sheet.target}
                trace={shown()}
                approvalCard={approvalCard()}
                cache={detailCache}
                processCache={processCache}
                opener={() => openerRow}
                stepBackRef={(fn) => {
                  sheetStepBack = fn;
                }}
                replaceHistory={sheet.replaceHistory}
                onDismissOverlay={() => {
                  if (lightbox() === null) return false;
                  setLightbox(null);
                  return true;
                }}
                onClose={closeSheet}
                onOpenConversation={openConversation}
                onOpenApproval={openApproval}
                onImage={openImage}
              />
            )}
          </Show>
        )}
      </Show>
      <Show when={lightbox()} keyed>
        {(current) => (
          <FileLightbox
            images={current.images}
            index={current.index}
            onClose={() => setLightbox(null)}
          />
        )}
      </Show>
      <Show when={conversation()} keyed>
        {(entry) => (
          <CodingConversationView
            commands={props.commands}
            computer={entry.target.computer}
            sessionId={entry.target.sessionId}
            focusProcessSessionId={entry.target.sessionId}
            seed={entry.target.item}
            mobile={narrow()}
            replaceHistory={entry.replaceHistory}
            hasParent
            restoreFocus={() => openerRow}
            onBack={() => setConversation(null)}
            onClose={() => {
              setConversation(null);
              props.onClose();
            }}
          />
        )}
      </Show>
    </>
  );
}
