//! Reading the current Host App route and its return/invite state.

export function isJoinLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/invite";
}

export function isSpaceInviteLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/space-invite";
}

export function isAdminLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/admin";
}

export function isResetLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/reset";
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

export function spaceInviteTokenFromLocation(): string {
  return isSpaceInviteLocation() ? hashTokenFromLocation() : "";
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
