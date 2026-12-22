import { createSignal, onCleanup } from "solid-js";

interface HistoryState {
  nehaRunDetails?: unknown;
  nehaRunDetailsSession?: unknown;
  [key: string]: unknown;
}

interface Layer {
  run: string;
  trigger: HTMLElement | null;
  focusAction: string | null;
  // The card body's scroll when a child Run opened over this layer.
  scrollTop: number;
}

function newSession(): string {
  return globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2);
}

// One Run details card over the mounted Chat and Bot panel. A phone gets a
// history step, so system Back closes the card before the surface beneath it.
// Parent and Subagent Runs form one in-memory stack; a phone keeps one history
// entry for the whole stack and replaces its marker as the reader moves.
// Closing the card dismisses the whole stack, while Back returns from a child
// Run to the parent card. The trigger stays in this controller: closing gives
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
      nehaRunDetails: run,
      nehaRunDetailsSession: session,
    };
  }
  function withoutRunDetails(): HistoryState {
    const state = { ...((history.state ?? {}) as HistoryState) };
    delete state.nehaRunDetails;
    delete state.nehaRunDetailsSession;
    return state;
  }
  const initial = recordedRun();
  let layers: Layer[] =
    initial === null ? [] : [{ run: initial, trigger: null, focusAction: null, scrollTop: 0 }];
  const [run, setRun] = createSignal<string | null>(initial);
  const [focusAction, setFocusAction] = createSignal<string | null>(null);
  const [hasParent, setHasParent] = createSignal(layers.length > 1);
  const [restoreScroll, setRestoreScroll] = createSignal<number | null>(null);
  let disposed = false;
  let closing = false;

  function currentScroll(): number {
    return document.querySelector<HTMLElement>(".run-details__body")?.scrollTop ?? 0;
  }

  function restoreFocus(target: HTMLElement | null) {
    queueMicrotask(() => {
      if (disposed) return;
      if (target?.isConnected) {
        target.focus();
        return;
      }
      // A parent Run remounts after its child closes, so the row that opened
      // the child is a new node. The parent reader's Back (or, at the root,
      // Close) is the stable target while a card remains.
      const stable =
        document.querySelector<HTMLElement>("[data-run-details-back]") ??
        document.querySelector<HTMLElement>("[data-run-details-close]");
      stable?.focus();
    });
  }

  function closeNow() {
    const trigger = layers[0]?.trigger ?? null;
    layers = [];
    setHasParent(false);
    setRestoreScroll(null);
    setRun(null);
    setFocusAction(null);
    restoreFocus(trigger);
  }

  function open(next: string, nextTrigger: HTMLElement, nextFocusAction?: string) {
    if (disposed || next === "") return;
    const focus = nextFocusAction ?? null;
    const replacing = run() !== null;
    if (!replacing) {
      layers = [];
      setRestoreScroll(null);
    }
    const top = layers.at(-1);
    if (top?.run === next) {
      // The same Run stays open: a new action merely moves the reader's place
      // inside it, without stacking a second layer or history step.
      if (nextFocusAction !== undefined) {
        top.focusAction = focus;
        setFocusAction(focus);
      }
      return;
    }
    // Opening a child over a parent remembers where the reader was, so Back
    // can put the parent card back at the same scroll position.
    if (replacing && top) top.scrollTop = currentScroll();
    layers.push({ run: next, trigger: nextTrigger, focusAction: focus, scrollTop: 0 });
    setRestoreScroll(null);
    setRun(next);
    setFocusAction(focus);
    setHasParent(layers.length > 1);
    if (!isMobile()) return;
    const state = markerState(next);
    if (recordedRun() !== null) history.replaceState(state, "");
    else history.pushState(state, "");
  }

  // Dismiss the whole card: the close control, Escape, a scrim press, and a
  // navigation away from the conversation all drop every stacked Run.
  function close() {
    if (run() === null || closing) return;
    if (isMobile() && recordedRun() !== null) {
      closing = true;
      history.back();
      return;
    }
    if (recordedRun() !== null) history.replaceState(withoutRunDetails(), "");
    closeNow();
  }

  // Step back from a child Run to the parent card without dismissing it.
  function back() {
    if (run() === null || layers.length < 2) return;
    layers.pop();
    const previous = layers.at(-1);
    if (!previous) return;
    setRestoreScroll(previous.scrollTop);
    setRun(previous.run);
    setFocusAction(previous.focusAction);
    setHasParent(layers.length > 1);
    if (recordedRun() !== null) history.replaceState(markerState(previous.run), "");
    // The parent card remounts its own Back/Close; the row that opened the
    // child is gone, so that stable control takes focus.
    restoreFocus(null);
  }

  function onPopState() {
    closing = false;
    const next = recordedRun();
    if (next === run()) return;
    if (next === null) {
      closeNow();
      return;
    }
    const at = layers.findIndex((layer) => layer.run === next);
    if (at >= 0) {
      layers.splice(at + 1);
      const restored = layers[at];
      if (restored) restored.focusAction = null;
    } else {
      layers = [{ run: next, trigger: null, focusAction: null, scrollTop: 0 }];
    }
    // The marker records only the Run, so Back and Forward open at its start.
    setFocusAction(null);
    setRestoreScroll(null);
    setRun(next);
    setHasParent(layers.length > 1);
  }

  function teardown() {
    disposed = true;
    window.removeEventListener("popstate", onPopState);
    if (recordedRun() !== null) history.replaceState(withoutRunDetails(), "");
    layers = [];
  }

  function dispose() {
    teardown();
    setFocusAction(null);
  }

  // A session exit drops the card and its history marker without touching the
  // browser's back stack; the next sign-in starts from the surface route.
  function reset() {
    closing = false;
    layers = [];
    setHasParent(false);
    setRestoreScroll(null);
    session = newSession();
    setRun(null);
    setFocusAction(null);
    if (history.state !== null) history.replaceState(withoutRunDetails(), "");
  }

  window.addEventListener("popstate", onPopState);
  onCleanup(teardown);

  return { run, focusAction, hasParent, restoreScroll, open, close, back, reset, dispose };
}
