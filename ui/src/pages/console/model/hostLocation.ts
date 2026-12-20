//! Reading the current Console route and its return/invite state.

import { pushConsoleHistory, replaceConsoleHistory } from "./consoleRoute";

const RETURN_SPACE_PARAM = "from";
const RETURN_SPACE_KEY = "neha.console.return";
const SPACE_ADDRESS = /^[a-z0-9][a-z0-9-]*$/;

function isSpaceAddress(value: string): boolean {
  return SPACE_ADDRESS.test(value);
}

/**
 * The Space address a Console arrival names, or none when it names no address
 * this client trusts. A Settings link on a subdomain Deployment carries
 * `?from=<slug>`; a same-deployment referrer names a sibling Space subdomain.
 * Whatever comes back is checked against the Account's own active Spaces, so
 * an unknown, foreign, or stopped address never becomes a navigation target.
 */
export function returnSpaceFromLocation(): string {
  const from = new URLSearchParams(window.location.search).get(RETURN_SPACE_PARAM)?.trim() ?? "";
  if (isSpaceAddress(from)) return from;
  const referrer = document.referrer;
  if (referrer === "") return "";
  try {
    const url = new URL(referrer);
    if (url.protocol !== "https:" && url.protocol !== "http:") return "";
    const host = window.location.hostname.toLowerCase();
    const source = url.hostname.toLowerCase();
    if (host === "" || source === host) return "";
    const suffix = `.${host}`;
    if (!source.endsWith(suffix)) return "";
    const label = source.slice(0, -suffix.length);
    return isSpaceAddress(label) ? label : "";
  } catch {
    return "";
  }
}

/** Keeps one Account's return Space for this browser tab. */
export function rememberReturnSpace(accountId: string, space: string): void {
  if (accountId === "" || !isSpaceAddress(space)) return;
  try {
    window.sessionStorage.setItem(`${RETURN_SPACE_KEY}.${accountId}`, space);
  } catch {
    // Storage can be unavailable; the return link simply stays absent.
  }
}

/** The return Space remembered for one Account in this browser tab. */
export function returnSpaceForAccount(accountId: string): string {
  if (accountId === "") return "";
  try {
    const stored = window.sessionStorage.getItem(`${RETURN_SPACE_KEY}.${accountId}`) ?? "";
    return isSpaceAddress(stored) ? stored : "";
  } catch {
    return "";
  }
}

/**
 * Consumes a Console arrival's return Space: remembers it for the Account and
 * removes `from` from the address bar so a reload or a copied link does not
 * repeat the hint. Answers the address to remember, or none.
 */
export function consumeReturnSpace(accountId: string): string {
  if (accountId === "") return "";
  const arrival = returnSpaceFromLocation();
  if (arrival !== "") rememberReturnSpace(accountId, arrival);
  const url = new URL(window.location.href);
  if (url.searchParams.has(RETURN_SPACE_PARAM)) {
    url.searchParams.delete(RETURN_SPACE_PARAM);
    replaceConsoleHistory(`${url.pathname}${url.search}${url.hash}`);
  }
  return returnSpaceForAccount(accountId);
}

export function isJoinLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/invite";
}

export function isSpaceInviteLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/space-invite";
}

export function isResetLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/reset";
}

export function isLoginLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/login";
}

export function isRegisterLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/register";
}

export function isDeviceLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/device";
}

export function deviceCodeFromLocation(): string | null {
  if (!isDeviceLocation()) return null;
  const code = new URLSearchParams(window.location.search).get("code")?.trim() ?? "";
  return code === "" ? null : code;
}

export function spaceReturnFromLocation(): string {
  const path = window.location.pathname.replace(/\/+$/, "") || "/";
  if (path !== "/" && path !== "/login") return "";
  return new URLSearchParams(window.location.search).get("space")?.trim() ?? "";
}

export function spaceReturnFailedFromLocation(): boolean {
  const path = window.location.pathname.replace(/\/+$/, "") || "/";
  if (path !== "/" && path !== "/login") return false;
  return new URLSearchParams(window.location.search).get("failed") === "1";
}

/** Whether this browser just tried the same automatic return. */
export function tookReturnAttempt(spaceId: string): boolean {
  const key = `neha.return.${spaceId}`;
  try {
    const previous = Number(window.sessionStorage.getItem(key) ?? "0");
    if (Number.isFinite(previous) && Date.now() - previous < 15_000) return true;
    window.sessionStorage.setItem(key, String(Date.now()));
  } catch {
    // Storage can be unavailable; the server-side failure page still stops.
  }
  return false;
}

export function hashTokenFromLocation(): string {
  const token = window.location.hash.slice(1);
  if (!token) return "";
  try {
    return decodeURIComponent(token);
  } catch {
    return token;
  }
}

export function inviteTokenFromLocation(): string {
  return isJoinLocation() ? hashTokenFromLocation() : "";
}

/**
 * The Space invitation this page was opened with, when it names one.
 *
 * A desktop connect may open `/device` with the invitation in the fragment:
 * the browser never sends a fragment to a server, so the secret stays out of
 * its logs while the page can still send a new Account to the invitation's own
 * registration route. The token is only read, never applied here: the pending
 * approval carries the invitation itself.
 */
export function spaceInviteTokenFromLocation(): string {
  const loginJoin =
    isLoginLocation() && new URLSearchParams(window.location.search).get("join") === "1";
  return isSpaceInviteLocation() || isRegisterLocation() || loginJoin || isDeviceLocation()
    ? hashTokenFromLocation()
    : "";
}

/**
 * Shows a checked invitation page without loading the page again.
 *
 * The address bar takes the invitation's own path and token, and the Console
 * reads its route again the way it does for a browser Back. The token stays in
 * the fragment, so it never reaches the deployment's server logs.
 */
export function enterInvitationRoute(url: string): void {
  const next = new URL(url);
  pushConsoleHistory(`${next.pathname}${next.search}${next.hash}`);
  window.dispatchEvent(new Event("popstate"));
}
