// A phone that connected through /connect can add Neha to its home screen.
//
// The hint is only worth showing while it adds something: a page already
// running as an installed app is home already, and a browser that may already
// notify has nothing to gain. The successful connect marks the hint for this
// tab only, so a later visit never raises it again; the first workspace render
// consumes the mark. A dismissal is a choice about the device, so it is kept in
// localStorage. Neither value is sensitive.
//
// An iPhone on Safari that never went through /connect still needs the same
// steps once: on HTTPS, outside every in-app browser and before the page is on
// the Home Screen, the first workspace render raises the same banner. Its own
// once-per-tab mark keeps it from repeating, and from stacking on the /connect
// hint, while the device's dismissal covers both.

import { type ClientEnvironment, currentClientEnvironment } from "../clientEnv";

const HINT_KEY = "neha.connect.homeScreenHint";
const DISMISSED_KEY = "neha.connect.homeScreenHint.dismissed";
const FIRST_VISIT_KEY = "neha.connect.homeScreenHint.firstVisit";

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
export function notificationsGranted(): boolean {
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

/**
 * Whether this is Safari on an iPhone or iPad that has not added the page
 * yet, on the HTTPS connection the Home Screen app needs. Safari is the one
 * iOS browser with Add to Home Screen; WeChat and iOS Chrome get their detour
 * from the Get the app entry instead of an automatic banner.
 */
export function firstVisitHomeScreenApplies(env: {
  platform: string;
  iosSafari: boolean;
  standalone: boolean;
  https: boolean;
}): boolean {
  return env.platform === "ios" && env.iosSafari && !env.standalone && env.https;
}

/** Leaves the home-screen hint for the workspace the connect lands on. */
export function markBrowserConnected(): void {
  try {
    sessionStorage.setItem(HINT_KEY, "1");
  } catch {
    // A browser that blocks storage simply shows no hint.
  }
}

function dismissed(): boolean {
  try {
    return localStorage.getItem(DISMISSED_KEY) === "1";
  } catch {
    return false;
  }
}

/** Remembers that this tab has had its one home-screen hint, whichever way it came. */
function markFirstVisitShown(): void {
  try {
    sessionStorage.setItem(FIRST_VISIT_KEY, "1");
  } catch {
    // A browser that blocks storage simply shows no hint.
  }
}

/**
 * Takes the first-visit hint for Safari on iOS, when this workspace render is
 * the one to raise it. The mark is written even when a dismissal says not to
 * show, so a later render never asks again.
 */
export function takeFirstVisitHint(env: ClientEnvironment, https: boolean): boolean {
  if (!firstVisitHomeScreenApplies({ ...env, https })) return false;
  try {
    if (sessionStorage.getItem(FIRST_VISIT_KEY) === "1") return false;
    markFirstVisitShown();
    return !dismissed();
  } catch {
    return false;
  }
}

/**
 * Takes the pending hint, if any: the mark a /connect left for this tab, or the
 * one first visit Safari on iOS pays to the workspace. A mark is removed even
 * when a dismissal says not to show it, so it cannot wait for a later visit;
 * and whichever hint is taken counts as this tab's one hint.
 */
export function takeBrowserConnectHint(): boolean {
  try {
    if (sessionStorage.getItem(HINT_KEY) === "1") {
      sessionStorage.removeItem(HINT_KEY);
      // The /connect hint is this tab's one hint too, so the first-visit
      // hint must not stack a second banner behind it.
      markFirstVisitShown();
      return localStorage.getItem(DISMISSED_KEY) !== "1";
    }
  } catch {
    // A browser that blocks storage shows no hint.
    return false;
  }
  return takeFirstVisitHint(
    currentClientEnvironment(),
    typeof location !== "undefined" && location.protocol === "https:",
  );
}

/** Remembers that this device does not want the home-screen hint again. */
export function dismissBrowserConnectHint(): void {
  try {
    localStorage.setItem(DISMISSED_KEY, "1");
  } catch {
    // The banner still closes for this page.
  }
}
