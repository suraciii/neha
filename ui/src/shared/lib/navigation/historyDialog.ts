import { createSignal, onCleanup } from "solid-js";

interface HistoryState {
  [key: string]: unknown;
}

function newSession(): string {
  return globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2);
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
}: {
  isMobile: () => boolean;
  key: string;
  // Runs when the User closes the dialog through its Close control or a
  // phone's system Back. `leave` and `dismiss` are surface changes, not closes.
  onClose?: () => void;
}) {
  const marker = `neha${key}`;
  const stamp = `neha${key}Session`;
  const session = newSession();

  function recorded(): boolean {
    const state = history.state as HistoryState | null;
    return state?.[stamp] === session && state?.[marker] === true;
  }

  function markedState(): HistoryState {
    return {
      ...((history.state ?? {}) as HistoryState),
      // Android's root test reads this marker: a dialog over the Chats root
      // still has an app step to return to, not the app's entry step.
      nehaDialog: true,
      [marker]: true,
      [stamp]: session,
    };
  }

  function withoutMarker(): HistoryState {
    const state = { ...((history.state ?? {}) as HistoryState) };
    delete state.nehaDialog;
    delete state[marker];
    delete state[stamp];
    return state;
  }

  const [open, setOpen] = createSignal(recorded());
  let disposed = false;
  let closing = false;

  function show(): void {
    if (disposed || open()) return;
    setOpen(true);
    if (isMobile() && !recorded()) history.pushState(markedState(), "");
  }

  // User-initiated close: a phone steps back over the dialog it opened, so
  // the system Back and the Close control reach the same surface.
  function close(): void {
    if (disposed || !open() || closing) return;
    if (isMobile() && recorded()) {
      closing = true;
      history.back();
      return;
    }
    setOpen(false);
    if (recorded()) history.replaceState(withoutMarker(), "");
    onClose?.();
  }

  // Drop the marker without stepping back, for a surface change that leaves
  // this dialog's entry behind. A navigation that replaces the entry itself
  // uses dismiss() instead.
  function leave(): void {
    if (disposed) return;
    setOpen(false);
    if (recorded()) history.replaceState(withoutMarker(), "");
  }

  // The caller's navigation replaces this dialog's history entry itself. Hide
  // the dialog now; the caller's replaceState consumes the marker.
  function dismiss(): void {
    if (disposed) return;
    setOpen(false);
  }

  function onPopState(): void {
    const wasOpen = open();
    closing = false;
    const next = recorded();
    setOpen(next);
    if (wasOpen && !next) onClose?.();
  }

  window.addEventListener("popstate", onPopState);
  onCleanup(() => {
    disposed = true;
    window.removeEventListener("popstate", onPopState);
    if (recorded()) history.replaceState(withoutMarker(), "");
  });

  return { open, show, close, leave, dismiss };
}
