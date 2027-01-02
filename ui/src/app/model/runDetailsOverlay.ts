import { createEffect, createSignal, onCleanup, untrack } from "solid-js";
import type { DirectInspectTarget, PlanPeekSource } from "@/pages/chat";
import { type BoundedHistoryBackHandle, stepHistoryBackBounded } from "@/shared/lib/navigation";

interface HistoryState {
  nehaDialog?: unknown;
  nehaRunDetails?: unknown;
  nehaRunDetailsSession?: unknown;
  [key: string]: unknown;
}

interface Layer {
  run: string;
  trigger: HTMLElement | null;
  focusAction: string | null;
  // Only the first layer can be the live plan. Its source never enters history.
  plan?: PlanPeekSource;
  // A direct inspection target, mutually exclusive with the live plan.
  inspect?: DirectInspectTarget;
  // The card body's scroll when the reader went one level deeper.
  scrollTop: number;
}

function newSession(): string {
  return globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2);
}

function sameInspectTarget(left: DirectInspectTarget, right: DirectInspectTarget): boolean {
  if (left.kind === "usage" && right.kind === "usage") return true;
  if (left.kind === "action" && right.kind === "action") return left.action === right.action;
  return false;
}

// One Run details card over the mounted Chat and Bot panel. A phone gets a
// history step, so system Back closes the card before the surface beneath it.
// Parent and Subagent Runs form one in-memory stack; a phone keeps one history
// entry for the whole stack and replaces its marker as the reader moves.
// Closing the card dismisses the whole stack, while Back returns from a child
// Run to the parent card or from a trace to its plan. Closing gives
// the keyboard back after the dialog has released its focus trap. A row that
// opens one action carries that action along, so the reader can land on it
// without losing the card's Back target; the marker itself keeps only the Run.
export function createRunDetailsOverlay({ isMobile }: { isMobile: () => boolean }) {
  // Each session stamps its history entries. Resetting rotates the stamp, so
  // Forward can never restore the previous account's reader.
  let session = newSession();
  function recordedRun(): string | null {
    const state = history.state as HistoryState | null;
    return state?.nehaRunDetailsSession === session &&
      typeof state.nehaRunDetails === "string" &&
      state.nehaRunDetails !== ""
      ? state.nehaRunDetails
      : null;
  }
  function markerState(run: string): HistoryState {
    return {
      ...((history.state ?? {}) as HistoryState),
      nehaDialog: true,
      nehaRunDetails: run,
      nehaRunDetailsSession: session,
    };
  }
  function hasOtherDialogMarker(state: HistoryState): boolean {
    return Object.entries(state).some(
      ([key, value]) => key !== "nehaDialog" && key.startsWith("neha") && value === true,
    );
  }
  function withoutRunDetails(): HistoryState {
    const state = { ...((history.state ?? {}) as HistoryState) };
    delete state.nehaRunDetails;
    delete state.nehaRunDetailsSession;
    // The Android shell reads nehaDialog to keep an overlay over the root from
    // counting as the root. Run details owns it only while no other dialog
    // marker still needs it on the entry.
    if (!hasOtherDialogMarker(state)) delete state.nehaDialog;
    return state;
  }
  const initial = recordedRun();
  let layers: Layer[] =
    initial === null ? [] : [{ run: initial, trigger: null, focusAction: null, scrollTop: 0 }];
  const [run, setRun] = createSignal<string | null>(initial);
  const [plan, setPlan] = createSignal<PlanPeekSource | null>(null);
  const [inspect, setInspect] = createSignal<DirectInspectTarget | null>(null);
  const [trigger, setTrigger] = createSignal<HTMLElement | null>(null);
  const view = () => (inspect() ? "inspect" : plan() ? "plan" : "run");
  const [focusAction, setFocusAction] = createSignal<string | null>(null);
  const [hasParent, setHasParent] = createSignal(layers.length > 1);
  const [restoreScroll, setRestoreScroll] = createSignal<number | null>(null);
  let disposed = false;
  let closing = false;
  let pendingBack: BoundedHistoryBackHandle | null = null;
  let inspectStepBack: (() => boolean) | undefined;

  function cancelPendingBack() {
    pendingBack?.cancel();
    pendingBack = null;
  }

  function currentScroll(): number {
    const selector = inspect()
      ? ".run-detail-sheet__body"
      : plan()
        ? ".plan-peek__body"
        : ".run-details__body";
    return document.querySelector<HTMLElement>(selector)?.scrollTop ?? 0;
  }

  function restoreFocus(target: HTMLElement | null, runId: string | null = null) {
    queueMicrotask(() => {
      if (disposed) return;
      if (target?.isConnected) {
        target.focus();
        return;
      }
      if (layers.length === 0) {
        // The frozen completed card may be gone with its trigger; land on the
        // Run's reply or the chat stream instead of dropping focus to body.
        const reply =
          runId === null
            ? undefined
            : [...document.querySelectorAll<HTMLElement>("[data-run-reply]")].find(
                (element) => element.dataset.runReply === runId,
              );
        const fallback = reply ?? document.querySelector<HTMLElement>(".chat__stream");
        if (fallback) {
          fallback.focus({ preventScroll: true });
          return;
        }
      }
      // A parent Run remounts after its child closes, so the row that opened
      // the child is a new node. The parent reader's Back (or, at the root,
      // Close) is the stable target while a card remains.
      const stable = document.querySelector<HTMLElement>(
        "[data-plan-peek-view], [data-run-details-back], [data-run-details-close]",
      );
      stable?.focus();
    });
  }

  function closeNow() {
    const trigger = layers[0]?.trigger ?? null;
    const closedRun = layers[0]?.run ?? null;
    layers = [];
    inspectStepBack = undefined;
    setHasParent(false);
    setRestoreScroll(null);
    setRun(null);
    setPlan(null);
    setInspect(null);
    setTrigger(null);
    setFocusAction(null);
    restoreFocus(trigger, closedRun);
  }

  function show(layer: Layer) {
    const parent = layers.at(-1);
    if (parent) parent.scrollTop = currentScroll();
    layers.push(layer);
    inspectStepBack = undefined;
    setRestoreScroll(null);
    setPlan(layer.plan ?? null);
    setInspect(layer.inspect ?? null);
    setTrigger(layer.trigger);
    setRun(layer.run);
    setFocusAction(layer.focusAction);
    setHasParent(layers.length > 1);
    if (!isMobile()) return;
    const state = markerState(layer.run);
    if (recordedRun() !== null) history.replaceState(state, "");
    else history.pushState(state, "");
  }

  function replaceTop(layer: Layer) {
    layers = [layer];
    inspectStepBack = undefined;
    setRestoreScroll(null);
    setPlan(layer.plan ?? null);
    setInspect(layer.inspect ?? null);
    setTrigger(layer.trigger);
    setRun(layer.run);
    setFocusAction(layer.focusAction);
    setHasParent(false);
    if (recordedRun() !== null) history.replaceState(markerState(layer.run), "");
  }

  function openPlan(next: string, trigger: HTMLElement, source: PlanPeekSource) {
    if (disposed || closing || next === "") return;
    const top = layers.at(-1);
    if (layers.length === 1 && top?.inspect) {
      replaceTop({ run: next, trigger, plan: source, focusAction: null, scrollTop: 0 });
      return;
    }
    if (run() !== null) return;
    show({ run: next, trigger, plan: source, focusAction: null, scrollTop: 0 });
  }

  function viewRunFromPlan(trigger: HTMLElement) {
    const top = layers.at(-1);
    if (!disposed && !closing && top?.plan) {
      show({ run: top.run, trigger, focusAction: null, scrollTop: 0 });
    }
  }

  function openInspect(next: string, target: DirectInspectTarget, nextTrigger: HTMLElement) {
    if (disposed || closing || next === "") return;
    const top = layers.at(-1);
    if (top?.run === next && top.inspect) {
      top.trigger = nextTrigger;
      setTrigger(nextTrigger);
      if (sameInspectTarget(top.inspect, target)) return;
      top.inspect = target;
      setInspect(target);
      return;
    }
    if (layers.length === 1 && top?.inspect && top.run !== next) {
      replaceTop({
        run: next,
        trigger: nextTrigger,
        focusAction: null,
        inspect: target,
        scrollTop: 0,
      });
      return;
    }
    show({ run: next, trigger: nextTrigger, focusAction: null, inspect: target, scrollTop: 0 });
  }

  function viewRunFromInspect(trigger: HTMLElement) {
    const top = layers.at(-1);
    if (!disposed && !closing && top?.inspect) {
      show({ run: top.run, trigger, focusAction: null, scrollTop: 0 });
    }
  }

  function open(next: string, nextTrigger: HTMLElement, nextFocusAction?: string) {
    if (disposed || closing || next === "") return;
    const focus = nextFocusAction ?? null;
    const top = layers.at(-1);
    if (top?.run === next && !top.plan && !top.inspect) {
      // The same Run stays open: a new action merely moves the reader's place
      // inside it, without stacking a second layer or history step.
      if (nextFocusAction !== undefined) {
        top.focusAction = focus;
        setFocusAction(focus);
      }
      return;
    }
    if (layers.length === 1 && top?.inspect && top.run !== next) {
      replaceTop({ run: next, trigger: nextTrigger, focusAction: focus, scrollTop: 0 });
      return;
    }
    show({ run: next, trigger: nextTrigger, focusAction: focus, scrollTop: 0 });
  }

  // Dismiss the whole card: the close control, Escape, a scrim press, and a
  // navigation away from the conversation all drop every stacked Run.
  function close() {
    if (run() === null || closing) return;
    if (isMobile() && recordedRun() !== null) {
      closing = true;
      cancelPendingBack();
      pendingBack = stepHistoryBackBounded(() => {
        pendingBack = null;
        if (disposed || !closing) return;
        closing = false;
        if (recordedRun() !== null) history.replaceState(withoutRunDetails(), "");
        closeNow();
      });
      return;
    }
    if (recordedRun() !== null) history.replaceState(withoutRunDetails(), "");
    closeNow();
  }

  // Step back inside the card without dismissing it.
  function back() {
    if (closing || run() === null || layers.length < 2) return;
    layers.pop();
    inspectStepBack = undefined;
    const previous = layers.at(-1);
    if (!previous) return;
    setRestoreScroll(previous.scrollTop);
    setPlan(previous.plan ?? null);
    setInspect(previous.inspect ?? null);
    setTrigger(previous.trigger);
    setRun(previous.run);
    setFocusAction(previous.focusAction);
    setHasParent(layers.length > 1);
    if (recordedRun() !== null) history.replaceState(markerState(previous.run), "");
    // The parent card remounts its own Back/Close; the row that opened the
    // child is gone, so that stable control takes focus.
    restoreFocus(null, previous.run);
  }

  function onPopState() {
    cancelPendingBack();
    const dismiss = closing;
    closing = false;
    const next = recordedRun();
    if (dismiss) {
      // Close stepped back onto another entry that still names this Run (a
      // dialog over the card inherited its marker). Close the card and clear
      // the marker from the entry Back landed on.
      if (next !== null) history.replaceState(withoutRunDetails(), "");
      closeNow();
      return;
    }
    if (next === run()) return;
    if (next === null) {
      // A phone has one step for the whole card. System Back from the trace
      // first reveals its live plan. Explicit Close still leaves in one step.
      if (
        isMobile() &&
        layers.length === 1 &&
        layers[0]?.inspect &&
        inspectStepBack?.() === false
      ) {
        history.pushState(markerState(layers[0].run), "");
        return;
      }
      const parent = layers.at(-2);
      if (isMobile() && parent?.plan && parent.trigger?.isConnected) {
        back();
        history.pushState(markerState(parent.run), "");
        return;
      }
      if (isMobile() && parent?.inspect) {
        back();
        history.pushState(markerState(parent.run), "");
        return;
      }
      closeNow();
      return;
    }
    const at = layers.findIndex((layer) => !layer.plan && !layer.inspect && layer.run === next);
    if (at >= 0) {
      layers.splice(at + 1);
      const restored = layers[at];
      if (restored) restored.focusAction = null;
    } else {
      layers = [{ run: next, trigger: null, focusAction: null, scrollTop: 0 }];
    }
    // The marker records only the Run, so Back and Forward open at its start.
    setPlan(null);
    setInspect(null);
    inspectStepBack = undefined;
    setFocusAction(null);
    setRestoreScroll(null);
    setTrigger(layers.at(-1)?.trigger ?? null);
    setRun(next);
    setHasParent(layers.length > 1);
  }

  function teardown() {
    disposed = true;
    cancelPendingBack();
    closing = false;
    inspectStepBack = undefined;
    window.removeEventListener("popstate", onPopState);
    if (recordedRun() !== null) history.replaceState(withoutRunDetails(), "");
    layers = [];
  }

  function dispose() {
    teardown();
    setInspect(null);
    setTrigger(null);
    setFocusAction(null);
  }

  // A session exit drops the card and its history marker without touching the
  // browser's back stack; the next sign-in starts from the surface route.
  function reset() {
    cancelPendingBack();
    closing = false;
    layers = [];
    inspectStepBack = undefined;
    setHasParent(false);
    setRestoreScroll(null);
    session = newSession();
    setRun(null);
    setPlan(null);
    setInspect(null);
    setTrigger(null);
    setFocusAction(null);
    if (history.state !== null) history.replaceState(withoutRunDetails(), "");
  }

  // A card opened on a wide window gains its phone step when the window
  // narrows, so a detail sheet's Back lands on the Run card beneath it.
  createEffect(
    () => isMobile(),
    (mobile) => {
      if (!mobile) return;
      untrack(() => {
        if (disposed || closing) return;
        const current = run();
        if (current === null || recordedRun() !== null) return;
        history.pushState(markerState(current), "");
      });
    },
  );

  window.addEventListener("popstate", onPopState);
  onCleanup(teardown);

  function stepBackRef(fn: (() => boolean) | undefined) {
    inspectStepBack = fn;
  }

  return {
    run,
    view,
    plan,
    inspect,
    trigger,
    focusAction,
    hasParent,
    restoreScroll,
    open,
    openPlan,
    viewRunFromPlan,
    openInspect,
    viewRunFromInspect,
    close,
    back,
    reset,
    dispose,
    stepBackRef,
  };
}
