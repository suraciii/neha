// A phone that connected through /connect can add Neha to its home screen.
//
// The hint is only worth showing while it adds something: a page already
// running as an installed app is home already, and a browser that may already
// notify has nothing to gain. The successful connect marks the hint for this
// tab only, so a later visit never raises it again; the first workspace render
// consumes the mark. A dismissal is a choice about the device, so it is kept in
// localStorage. Neither value is sensitive.

const HINT_KEY = "neha.connect.homeScreenHint";
const DISMISSED_KEY = "neha.connect.homeScreenHint.dismissed";

/** Whether this page is already running as an installed app. */
function installedAsApp(): boolean {
  try {
    if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
      if (window.matchMedia("(display-mode: standalone)").matches) return true;
    }
  } catch {
    // A browser that refuses the query still answers the iOS flag below.
  }
  if (typeof navigator === "undefined") return false;
  const standalone = (navigator as Navigator & { standalone?: boolean }).standalone;
  return standalone === true;
}

/** Whether this browser is already allowed to notify the User. */
function notificationsGranted(): boolean {
  return typeof Notification !== "undefined" && Notification.permission === "granted";
}

/**
 * Whether the home-screen hint would still add something in this browser. A
 * page that is already installed is its own home screen, and a browser that may
 * already notify has no reason to be added.
 */
export function browserConnectHintApplies(): boolean {
  return !installedAsApp() && !notificationsGranted();
}

/** Leaves the home-screen hint for the workspace the connect lands on. */
export function markBrowserConnected(): void {
  try {
    sessionStorage.setItem(HINT_KEY, "1");
  } catch {
    // A browser that blocks storage simply shows no hint.
  }
}

/**
 * Takes the pending hint, if any. The mark is removed even when a dismissal
 * says not to show it, so it cannot wait for a later visit.
 */
export function takeBrowserConnectHint(): boolean {
  try {
    if (sessionStorage.getItem(HINT_KEY) !== "1") return false;
    sessionStorage.removeItem(HINT_KEY);
    return localStorage.getItem(DISMISSED_KEY) !== "1";
  } catch {
    return false;
  }
}

/** Remembers that this device does not want the home-screen hint again. */
export function dismissBrowserConnectHint(): void {
  try {
    localStorage.setItem(DISMISSED_KEY, "1");
  } catch {
    // The banner still closes for this page.
  }
}
