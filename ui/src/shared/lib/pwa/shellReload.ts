// Opening the version the Space serves right now.
//
// A controlled page's navigation is answered from the shell cache first, so a
// plain reload can reopen the build the page already runs. The recovery route
// sits under /api, which the worker never answers, and serves the current
// index.html directly; the page verifies it before leaving the current build.
// The route the reader was on rides in the query and replaces the recovery URL
// before the app renders. The history entry's own state and fragment travel in
// sessionStorage, so the phone's screen survives without putting the fragment
// on the request line.

const RECOVERY_PATH = "/api/shell";
// The worker's shell cache. Its "/" entry is the navigation fallback, so a
// stale copy would reopen the build the page just left.
const SHELL_CACHE = "neha-shell-v8";
// The handoff between the page leaving and the recovered page taking over. It
// lives in the tab, so another tab's recovery cannot overwrite this one.
const HANDOFF_KEY = "neha.shell-handoff";
// The last automatic reload after a failed dynamic import, kept in the tab so
// a chunk that stays broken cannot reload the page forever.
const PRELOAD_RELOAD_KEY = "neha.preload-reload";
const PRELOAD_RELOAD_WINDOW_MS = 10_000;
// The entry script a built shell carries; the worker uses the same shape, and a
// maintenance page with a root element is not a client.
const ENTRY_SCRIPT = /<script[^>]+src="[^"]*\/assets\/[^"]+\.(?:js|mjs)"/i;

interface Handoff {
  state: unknown;
  hash: string;
}

/** The path and query to return to after the recovery navigation. */
function returnPath(): string {
  const path = `${location.pathname}${location.search}`;
  return path.startsWith(RECOVERY_PATH) ? "/" : path;
}

/** Whether a recovery route's answer is the client shell. */
function isShell(html: string): boolean {
  return html.includes('id="root"') && ENTRY_SCRIPT.test(html);
}

/** Saves what history.replaceState cannot carry through a new document. */
function saveHandoff(hash: string): void {
  const handoff: Handoff = { state: history.state, hash };
  try {
    sessionStorage.setItem(HANDOFF_KEY, JSON.stringify(handoff));
  } catch {
    // A state the browser cannot stringify (or storage being unavailable)
    // costs the screen, not the recovery itself.
    try {
      sessionStorage.setItem(HANDOFF_KEY, JSON.stringify({ state: null, hash }));
    } catch {
      // The route still comes back from the query.
    }
  }
}

function readHandoff(): Handoff {
  try {
    const raw = sessionStorage.getItem(HANDOFF_KEY);
    sessionStorage.removeItem(HANDOFF_KEY);
    if (!raw) return { state: null, hash: "" };
    const parsed = JSON.parse(raw) as { state?: unknown; hash?: unknown };
    return {
      state: parsed.state ?? null,
      hash: typeof parsed.hash === "string" && parsed.hash.startsWith("#") ? parsed.hash : "",
    };
  } catch {
    return { state: null, hash: "" };
  }
}

/**
 * Drops the worker's navigation fallback before either recovery leaves the
 * page, so the next navigation reads the Space instead of the old shell.
 */
async function forgetCachedShell(): Promise<void> {
  try {
    const cache = await caches.open(SHELL_CACHE);
    await cache.delete("/");
  } catch {
    // Without the Cache API (or a failed delete) the next ordinary visit may
    // reopen the old shell; the recovery itself still runs.
  }
}

/**
 * Navigates to the client the Space serves now.
 *
 * The recovery entry replaces this one, so Back does not reopen the build the
 * reader just left. A failed read keeps this page.
 * @param navigate - how the page leaves; a replacing browser navigation by default.
 * @returns whether the navigation started.
 */
export async function reloadToCurrentShell(
  navigate: (url: string) => void = (url) => location.replace(url),
): Promise<boolean> {
  try {
    const response = await fetch(RECOVERY_PATH, { cache: "no-store", credentials: "same-origin" });
    if (!response.ok) return false;
    const type = (response.headers.get("content-type") ?? "").toLowerCase();
    if (!type.includes("text/html")) return false;
    if (!isShell(await response.text())) return false;
    saveHandoff(location.hash);
    await forgetCachedShell();
    navigate(`${RECOVERY_PATH}?to=${encodeURIComponent(returnPath())}`);
    return true;
  } catch {
    return false;
  }
}

/**
 * Reloads the page once after a dynamic import failed.
 *
 * A deployment can retire an asset name while a page still asks for it. The
 * worker's shell entry must go first, or the reload reopens the same stale
 * build and asks for the same missing chunk. The latch in the tab stops a
 * chunk that stays broken from reloading the page in a loop.
 */
export function installPreloadReload(target: Window = window): void {
  target.addEventListener("vite:preloadError", (event) => {
    const now = Date.now();
    try {
      const raw = target.sessionStorage.getItem(PRELOAD_RELOAD_KEY);
      const last = raw === null ? null : Number(raw);
      if (last !== null && Number.isFinite(last) && now - last < PRELOAD_RELOAD_WINDOW_MS) return;
      target.sessionStorage.setItem(PRELOAD_RELOAD_KEY, String(now));
    } catch {
      // Without the latch one broken chunk could reload the page forever, so
      // a tab that cannot record it keeps the page it has.
      return;
    }
    event.preventDefault();
    // The purge is guarded and never rejects; the reload runs either way.
    void forgetCachedShell().then(() => target.location.reload());
  });
}

/**
 * Puts the reader back on the route the recovery navigation left.
 * Runs at the entry, before the app reads the route.
 */
export function restoreShellRoute(): void {
  if (location.pathname !== RECOVERY_PATH) return;
  const to = new URLSearchParams(location.search).get("to");
  let target: URL;
  try {
    target = new URL(to ?? "/", location.origin);
  } catch {
    target = new URL("/", location.origin);
  }
  // A path that escapes this origin, or that points back at the recovery route,
  // is not the reader's route. A backslash is normalised to a slash by the URL
  // parser, so the origin check is the one that matters.
  if (target.origin !== location.origin || target.pathname.startsWith(RECOVERY_PATH)) {
    target = new URL("/", location.origin);
  }
  const handoff = readHandoff();
  history.replaceState(handoff.state, "", `${target.pathname}${target.search}${handoff.hash}`);
}
