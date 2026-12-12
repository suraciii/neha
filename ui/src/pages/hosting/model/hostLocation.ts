//! Reading the current Host App route and its return/invite state.

export function isJoinLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/invite";
}

export function isSpaceInviteLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/space-invite";
}

export function isAdminLocation(): boolean {
  const path = window.location.pathname.replace(/\/+$/, "");
  return path === "/admin" || path.startsWith("/admin/");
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

export function isAccountLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/account";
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
 * The address bar takes the invitation's own path and token, and the Host App
 * reads its route again the way it does for a browser Back. The token stays in
 * the fragment, so it never reaches the deployment's server logs.
 */
export function enterInvitationRoute(url: string): void {
  const next = new URL(url);
  window.history.pushState(null, "", `${next.pathname}${next.search}${next.hash}`);
  window.dispatchEvent(new Event("popstate"));
}
