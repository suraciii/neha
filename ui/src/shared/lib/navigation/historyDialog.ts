import { createEffect, createSignal, onCleanup, untrack } from "solid-js";
import { type BoundedHistoryBackHandle, stepHistoryBackBounded } from "./boundedHistoryBack";

interface HistoryState {
  [key: string]: unknown;
}

function newSession(): string {
  return globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2);
}

// A dialog that takes over the current entry from another dialog (a Task card
// succeeding a request queue or waiting sheet) clears that dialog's markers so
// the replaced step cannot be reopened or read as still open.
function withoutDialogMarkers(state: HistoryState): HistoryState {
  const next = { ...state };
  for (const key of Object.keys(next)) {
    if (key === "nehaDialog" || (key.startsWith("neha") && next[key] === true)) {
      delete next[key];
      delete next[`${key}Session`];
    }
  }
  return next;
}

// A dialog step can sit over Run details, which marks the entry with the Run
// id rather than as another history dialog. That overlay still needs
// nehaDialog for Android's root test while it remains on the entry.
function keepsDialogMarker(state: HistoryState): boolean {
  if (typeof state.nehaRunDetails === "string" && state.nehaRunDetails !== "") return true;
  return Object.entries(state).some(
    ([key, value]) => key !== "nehaDialog" && key.startsWith("neha") && value === true,
  );
}

// One modal that a phone's Back closes before the surface below it. The
// marker rides on the route's existing Screen fields, so the Android shell
// keeps treating the entry as the same surface, not as the app root. The
// session stamp stops Forward after a reload or sign-out from reopening a
// dialog this page did not show.
export function createHistoryDialog({
  isMobile,
  key,
  onClose,
  onBack,
  onStaleStep,
  suspended,
}: {
  isMobile: () => boolean;
  key: string;
  // Runs when the User closes the dialog through its Close control or a
  // phone's system Back. `leave` and `dismiss` are surface changes, not closes.
  onClose?: () => void;
  // Runs when a system Back would leave the dialog's own step. Returning true
  // consumes that Back for a layer inside the dialog: the step is put back so
  // the dialog stays open over the screen beneath it. Returning false closes
  // the dialog as usual.
  onBack?: () => boolean;
  // Runs when a Back or Forward lands on a recorded step of this dialog while
  // it is closed. Returning true drops that stale marker instead of reopening
  // the dialog, for a dialog whose open state lives elsewhere and closed when
  // another surface moved over its step.
  onStaleStep?: () => boolean;
  // While another surface owns the foreground (the triage deck is suspended),
  // a Back that lands on an intermediate overlay step must leave this dialog
  // open without pushing a replacement step over the user's navigation.
  suspended?: () => boolean;
}) {
  const marker = `neha${key}`;
  const stamp = `neha${key}Session`;
  const session = newSession();
  // The state under the dialog's step, kept so a consumed Back can put the
  // dialog's step back over the same screen.
  let baseState: HistoryState | null = null;

  function recorded(): boolean {
    const state = history.state as HistoryState | null;
    return state?.[stamp] === session && state?.[marker] === true;
  }

  function markedState(base: HistoryState | null = baseState): HistoryState {
    return {
      ...((base ?? history.state ?? {}) as HistoryState),
      // Android's root test reads this marker: a dialog over the Chats root
      // still has an app step to return to, not the app's entry step.
      nehaDialog: true,
      [marker]: true,
      [stamp]: session,
    };
  }

  function withoutMarker(): HistoryState {
    const state = { ...((history.state ?? {}) as HistoryState) };
    delete state[marker];
    delete state[stamp];
    if (!keepsDialogMarker(state)) delete state.nehaDialog;
    return state;
  }

  const [open, setOpen] = createSignal(recorded());
  let disposed = false;
  let closing = false;
  let pendingBack: BoundedHistoryBackHandle | null = null;

  function cancelPendingBack(): void {
    pendingBack?.cancel();
    pendingBack = null;
  }

  // Opens the dialog and gives a phone one history step for it. `replace`
  // hands the dialog the current entry instead of adding a step, for a task
  // card that succeeds the queue or sheet whose step was already the current
  // one.
  function show(options: { replace?: boolean } = {}): void {
    if (disposed) return;
    cancelPendingBack();
    closing = false;
    const wasOpen = open();
    if (!wasOpen) setOpen(true);
    if (!isMobile() || recorded()) return;
    if (options.replace === true) {
      baseState = withoutDialogMarkers((history.state ?? {}) as HistoryState);
      history.replaceState(markedState(baseState), "");
      return;
    }
    // An open dialog whose marker was replaced away (for example by a Chat
    // handoff that erased the entry) records a fresh step instead of leaving
    // the phone with no Back target.
    baseState = { ...((history.state ?? {}) as HistoryState) };
    history.pushState(markedState(baseState), "");
  }

  // User-initiated close: a phone steps back over the dialog it opened, so
  // the system Back and the Close control reach the same surface.
  function close(): void {
    if (disposed || !open() || closing) return;
    if (isMobile() && recorded()) {
      closing = true;
      cancelPendingBack();
      pendingBack = stepHistoryBackBounded(() => {
        pendingBack = null;
        if (disposed || !closing) return;
        closing = false;
        setOpen(false);
        if (recorded()) history.replaceState(withoutMarker(), "");
        onClose?.();
      });
      return;
    }
    setOpen(false);
    if (recorded()) history.replaceState(withoutMarker(), "");
    onClose?.();
  }

  // Drop the marker without stepping back, for a surface change that leaves
  // this dialog's entry behind. Returns true when this dialog owned a recorded
  // history step on the current entry, so a successor knows whether to reuse
  // that entry or push its own. A navigation that replaces the entry itself
  // uses dismiss() instead.
  function leave(): boolean {
    if (disposed) return false;
    cancelPendingBack();
    closing = false;
    const hadRecorded = recorded();
    setOpen(false);
    baseState = null;
    if (hadRecorded) history.replaceState(withoutMarker(), "");
    return hadRecorded;
  }

  // The caller's navigation replaces this dialog's history entry itself. Hide
  // the dialog now; the caller's replaceState consumes the marker.
  function dismiss(): void {
    if (disposed) return;
    cancelPendingBack();
    closing = false;
    setOpen(false);
    baseState = null;
  }

  function onPopState(): void {
    cancelPendingBack();
    const wasOpen = open();
    const wasClosing = closing;
    closing = false;
    const next = recorded();
    if (wasOpen && !next && !wasClosing && suspended?.() === true) return;
    if (wasOpen && !next && !wasClosing && onBack?.() === true) {
      // An inner layer consumed the Back: on a phone put the dialog's own step
      // back over the screen it was opened from. A wide window's dialog has no
      // history step of its own, so it simply stays open.
      if (isMobile()) history.pushState(markedState(), "");
      return;
    }
    if (!wasOpen && next && onStaleStep?.() === true) {
      history.replaceState(withoutMarker(), "");
      return;
    }
    setOpen(next);
    if (wasOpen && !next) onClose?.();
  }

  // A dialog opened on a wide window gains its phone step when the window
  // narrows, so system Back closes it before the surface beneath it.
  createEffect(
    () => isMobile(),
    (mobile) => {
      if (!mobile) return;
      untrack(() => {
        if (disposed || closing || !open() || recorded()) return;
        baseState = { ...((history.state ?? {}) as HistoryState) };
        history.pushState(markedState(baseState), "");
      });
    },
  );

  window.addEventListener("popstate", onPopState);
  onCleanup(() => {
    disposed = true;
    cancelPendingBack();
    closing = false;
    window.removeEventListener("popstate", onPopState);
    if (recorded()) history.replaceState(withoutMarker(), "");
  });

  return { open, show, close, leave, dismiss, recorded };
}
