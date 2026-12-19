// One-use handoff from Neha Desktop to the system browser.
//
// The Desktop opens this page with `#browser-handoff=<code>`; the fragment is
// never sent to a server, is removed before the code is redeemed, and the
// response sets the ordinary HttpOnly Host Session cookie. A failed redemption
// leaves the normal signed-out page instead of keeping the code in the URL.

const HANDOFF_KEY = "browser-handoff";

/** Reads the handoff code from one fragment, or null when it names none. */
export function handoffCodeIn(hash: string): string | null {
  const raw = hash.startsWith("#") ? hash.slice(1) : hash;
  if (raw === "") return null;
  const code = new URLSearchParams(raw).get(HANDOFF_KEY)?.trim() ?? "";
  return code === "" ? null : code;
}

/** Removes the handoff fragment while keeping the path and search query. */
export function clearHandoffFragment(): void {
  if (typeof location === "undefined") return;
  history.replaceState(history.state, "", `${location.pathname}${location.search}`);
}

/**
 * Redeems a Desktop handoff code before the app boots.
 *
 * Returns whether a code was found and redeemed. The fragment is cleared
 * before the request is sent so a failure never leaves the code in history.
 */
export async function redeemBrowserHandoff(fetcher: typeof fetch = fetch): Promise<boolean> {
  if (typeof location === "undefined") return false;
  const code = handoffCodeIn(location.hash);
  if (code === null) return false;
  clearHandoffFragment();
  try {
    const response = await fetcher("/api/host/session/browser-handoff/redeem", {
      method: "POST",
      credentials: "same-origin",
      headers: { accept: "application/json", "content-type": "application/json" },
      body: JSON.stringify({ code }),
    });
    return response.ok;
  } catch {
    return false;
  }
}
