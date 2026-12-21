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
}

function newSession(): string {
  return globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2);
}

// One Run details surface over the mounted Chat and Bot panel. A phone gets a
// history step, so system Back closes the reader before the surface beneath it.
// Parent and Subagent Runs form one in-memory stack; a phone keeps one history
// entry for the whole stack and replaces its marker as the reader moves.
// The trigger stays in this controller: closing gives the keyboard back after
// the reader has released its focus trap. A row that opens one action carries
// that action along, so the reader can land on it without losing the surface's
// Back target; the marker itself keeps only the Run.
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
  const [run, setRun] = createSignal<string | null>(initial);
  const [focusAction, setFocusAction] = createSignal<string | null>(null);
  let layers: Layer[] =
    initial === null ? [] : [{ run: initial, trigger: null, focusAction: null }];
  let disposed = false;
  let closing = false;

  function restoreFocus(target: HTMLElement | null) {
    queueMicrotask(() => {
      if (disposed) return;
      if (target?.isConnected) {
        target.focus();
        return;
      }
      // A parent Run remounts after its child closes, so the row that opened
      // the child is a new node. The parent reader's Back is the stable target.
      document.querySelector<HTMLElement>("[data-run-details-back]")?.focus();
    });
  }

  function closeNow() {
    setRun(null);
    setFocusAction(null);
    restoreFocus(layers[0]?.trigger ?? null);
  }

  function open(next: string, nextTrigger: HTMLElement, nextFocusAction?: string) {
    if (disposed || next === "") return;
    const focus = nextFocusAction ?? null;
    const replacing = run() !== null;
    if (!replacing) layers = [];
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
    layers.push({ run: next, trigger: nextTrigger, focusAction: focus });
    setRun(next);
    setFocusAction(focus);
    if (!isMobile()) return;
    const state = markerState(next);
    if (recordedRun() !== null) history.replaceState(state, "");
    else history.pushState(state, "");
  }

  function close() {
    if (run() === null || closing) return;
    if (layers.length > 1) {
      layers.pop();
      const previous = layers.at(-1);
      if (!previous) return;
      setRun(previous.run);
      setFocusAction(previous.focusAction);
      if (recordedRun() !== null) {
        history.replaceState(markerState(previous.run), "");
      }
      // The parent reader remounts its own Back; the row that opened the
      // child is gone, so Back is the stable target while a reader remains.
      restoreFocus(null);
      return;
    }
    if (isMobile() && recordedRun() === run()) {
      closing = true;
      history.back();
    } else {
      if (recordedRun() !== null) history.replaceState(withoutRunDetails(), "");
      closeNow();
    }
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
      layers = [{ run: next, trigger: null, focusAction: null }];
    }
    // The marker records only the Run, so Back and Forward open at its start.
    setFocusAction(null);
    setRun(next);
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

  // A session exit drops the reader and its history marker without touching
  // the browser's back stack; the next sign-in starts from the surface route.
  function reset() {
    closing = false;
    layers = [];
    session = newSession();
    setRun(null);
    setFocusAction(null);
    if (history.state !== null) history.replaceState(withoutRunDetails(), "");
  }

  window.addEventListener("popstate", onPopState);
  onCleanup(teardown);

  return { run, focusAction, open, close, reset, dispose };
}
