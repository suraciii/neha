// The browser's own offer to install this page as an app.
//
// Chromium fires `beforeinstallprompt` once it judges the page installable, and
// the event carries a `prompt()` that shows the browser's own install dialog.
// The event is not replayable: a browser fires it once per page load, and
// calling `prompt()` after the reader has dismissed it does nothing. So the
// event is held here, the first time it arrives, until the reader asks for it
// from the Get the app dialog.
//
// A browser that never fires it (Safari, Firefox, an insecure origin) simply
// leaves the offer empty, and the dialog falls back to its one-line menu
// instructions. Nothing here contacts a server: this is the browser's own
// event, and the promise it resolves with stays on this page.

/** The one deferred prompt this page holds, if the browser offered one. */
interface InstallPrompt {
  prompt(): Promise<void>;
  userChoice: Promise<{ outcome: "accepted" | "dismissed" }>;
}

let deferred: InstallPrompt | null = null;
let installed = false;
const listeners = new Set<() => void>();
const installedListeners = new Set<() => void>();
const captured = new WeakSet<Window>();

function notify(): void {
  for (const listener of listeners) {
    listener();
  }
}

function notifyInstalled(): void {
  for (const listener of installedListeners) {
    listener();
  }
}

/**
 * Whether the browser has offered its own install dialog on this page.
 *
 * A reactive reader calls this after subscribing with `watchInstallPrompt`, so
 * a dialog that is already open learns about an offer that arrives later.
 */
export function canInstallFromPrompt(): boolean {
  return deferred !== null;
}

/** Whether the browser has fired `appinstalled` during this page's lifetime. */
export function wasAppInstalled(): boolean {
  return installed;
}

/** Subscribes to the offer arriving or being spent. Returns the unsubscribe. */
export function watchInstallPrompt(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Subscribes to the browser confirming that this page was installed as an app. */
export function watchAppInstalled(listener: () => void): () => void {
  installedListeners.add(listener);
  return () => {
    installedListeners.delete(listener);
  };
}

/**
 * Shows the browser's own install dialog, when it offered one.
 *
 * Returns whether the dialog was shown. The held prompt is spent either way:
 * the browser will not offer it again after a choice, and keeping it would let
 * a second click call a dead prompt.
 */
export async function promptInstall(): Promise<boolean> {
  const prompt = deferred;
  if (prompt === null) return false;
  deferred = null;
  notify();
  try {
    await prompt.prompt();
    await prompt.userChoice;
    return true;
  } catch {
    // A browser that refuses the prompt leaves the reader with the menu
    // instructions the dialog already shows.
    return false;
  }
}

/** Forgets the held prompt and installed flag, for a test that wants a fresh page. */
export function resetInstallPrompt(): void {
  deferred = null;
  installed = false;
  notify();
  notifyInstalled();
}

/**
 * Starts holding the browser's install offer for this page.
 *
 * Called once from the app entry. A second call is harmless: the listener is
 * the same shape, and the newest event simply replaces the held one.
 */
export function installPromptCapture(target: Window = window): void {
  if (typeof target.addEventListener !== "function") return;
  // One listener per window, so a second call (a re-import in a test, a hot
  // reload) does not hold the same offer twice.
  if (captured.has(target)) return;
  captured.add(target);
  target.addEventListener("beforeinstallprompt", (event) => {
    // Without this the browser would show its own banner on its own schedule,
    // outside the one dialog this client controls.
    event.preventDefault();
    deferred = event as unknown as InstallPrompt;
    notify();
  });
  target.addEventListener("appinstalled", () => {
    // The page is an app now: the offer is spent and every surface can drop
    // its install prompt.
    deferred = null;
    installed = true;
    notify();
    notifyInstalled();
  });
}
