// Shared Run trace loading for the full Run reader and the direct inspection
// sheet. Both read the newest backward page and locate an older action by
// merging overlapping Step slices in the server's order.
import type {
  Commands,
  RunTrace,
  RunTraceResult,
  TraceAction,
  TraceDirection,
  TraceStep,
} from "@/shared/api";

export const PAGE_SIZE = 20;

type ActionOrderRequest = Pick<RunTrace, "step_cursor" | "action_cursor">;

function actionOrderKey(step: number, action: string): string {
  return `${step}\u0000${action}`;
}

export function firstStep(steps: TraceStep[]): number | undefined {
  return steps.reduce<number | undefined>((first, step) => {
    if (first === undefined || step.step < first) return step.step;
    return first;
  }, undefined);
}

export function lastStep(steps: TraceStep[]): number | undefined {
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

export function findTraceAction(trace: RunTraceResult, action: string): TraceAction | undefined {
  for (const step of trace.steps) {
    for (const candidate of step.actions) {
      if (candidate.action === action) return candidate;
    }
  }
  return undefined;
}

export function stepOfTraceAction(trace: RunTraceResult, action: string): number | null {
  for (const step of trace.steps) {
    for (const candidate of step.actions) {
      if (candidate.action === action) return step.step;
    }
  }
  return null;
}

// Records where each loaded call sits inside its Step. A page that re-reads a
// Step from the other edge can overlap calls the trace already holds; the
// ordinal lets the merge put both slices back in the server's order.
export function recordActionOrder(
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

export function mergeTrace(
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

export async function fetchInitialRunTrace(
  commands: Commands,
  run: string,
): Promise<RunTraceResult> {
  return commands.command("run_trace", {
    run,
    direction: "backward",
    limit: PAGE_SIZE,
  });
}

export interface TraceLocateOptions {
  order: Map<string, number>;
  isCurrent?: () => boolean;
  onPage?: (trace: RunTraceResult, earlierCursor: number | undefined) => void;
  onPaging?: (paging: "earlier" | null) => void;
  onError?: () => void;
}

export interface LocatedTraceAction {
  trace: RunTraceResult;
  step: number;
  action: TraceAction;
}

// A live row that asked for one action: read back as far as the action lives
// and return its merged trace, step, and action.
export async function locateTraceAction(
  commands: Commands,
  run: string,
  focus: string,
  initial: RunTraceResult,
  options: TraceLocateOptions,
): Promise<LocatedTraceAction | null> {
  let current = initial;
  let earlierCursor = initial.next_action_cursor;
  const seen = new Set<string>();
  const isCurrent = options.isCurrent ?? (() => true);
  while (findTraceAction(current, focus) === undefined) {
    if (!isCurrent()) return null;
    const edge = firstStep(current.steps);
    if (edge === undefined) break;
    if (earlierCursor === undefined && !current.has_earlier) break;
    const stepCursor = earlierCursor === undefined ? edge - 1 : edge;
    const key = `${stepCursor}:${earlierCursor ?? ""}`;
    if (seen.has(key)) break;
    seen.add(key);
    const requestActionCursor = earlierCursor;
    options.onPaging?.("earlier");
    try {
      const next = await commands.command("run_trace", {
        run,
        step_cursor: stepCursor,
        ...(requestActionCursor === undefined ? {} : { action_cursor: requestActionCursor }),
        direction: "backward",
        limit: PAGE_SIZE,
      });
      if (!isCurrent()) return null;
      recordActionOrder(options.order, next, "backward", {
        step_cursor: stepCursor,
        ...(requestActionCursor === undefined ? {} : { action_cursor: requestActionCursor }),
      });
      current = mergeTrace(current, next, "backward", options.order);
      earlierCursor = next.next_action_cursor;
      options.onPage?.(current, next.next_action_cursor);
    } catch {
      if (isCurrent()) options.onError?.();
      break;
    } finally {
      if (isCurrent()) options.onPaging?.(null);
    }
  }
  if (!isCurrent()) return null;
  const found = findTraceAction(current, focus);
  if (found === undefined) return null;
  const step = stepOfTraceAction(current, focus);
  if (step === null) return null;
  return { trace: current, step, action: found };
}
