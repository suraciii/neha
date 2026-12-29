// Opening the version the Space serves right now.
//
// An older worker or a timed-out/offline navigation can still leave a tab on a
// cached shell, so a plain reload may not leave a stale build. The recovery
// route sits under /api, which the worker never answers, and serves the current
// index.html directly; the page verifies it before leaving the current build.
// The route the reader was on rides in the query and replaces the recovery URL
// before the app renders. The history entry's own state and fragment travel in
// sessionStorage, so the phone's screen survives without putting the fragment
// on the request line.

import { hostEndpoints, spaceEndpoints } from "@/generated/endpoints";

import { clearCursor } from "../session/cursor";
import { pageRelease } from "./release";
import { SHELL_CACHE_PREFIX } from "./shellCache";

const RECOVERY_PATH = spaceEndpoints.shell;
const HOST_PROBE_PATH = hostEndpoints.config;
// Any matching cache's "/" entry is the navigation fallback, so a stale copy
// would reopen the build the page left.
// The handoff between the page leaving and the recovered page taking over. It
// lives in the tab, so another tab's recovery cannot overwrite this one.
const HANDOFF_KEY = "neha.shell-handoff";
// The last automatic reload after a failed dynamic import, kept in the tab so
// a chunk that stays broken cannot reload the page forever.
const PRELOAD_RELOAD_KEY = "neha.preload-reload";
const PRELOAD_RELOAD_WINDOW_MS = 10_000;
// The last automatic reload from one build onto another, kept per tab so a
// cached or bundled shell that lands back on the same build never reloads in a
// loop for that target pair.
const OUTDATED_RELOAD_KEY = "neha.outdated-reload";
// The entry script a built shell carries; the worker uses the same shape, and a
// maintenance page with a root element is not a client.
const ENTRY_SCRIPT = /<script[^>]+src="[^"]*\/assets\/[^"]+\.(?:js|mjs)"/i;
const BUILD_META =
  /<meta\b[^>]*name=["']neha-build["'][^>]*content=["']([^"']+)["']|<meta\b[^>]*content=["']([^"']+)["'][^>]*name=["']neha-build["']/i;

// Active speculative chunk warm-ups (such as idle or hover ScreenPanel loads).
// A failure during a speculative warm-up must never reload the page.
let speculativePreloads = 0;

/**
 * Marks an in-flight speculative chunk warm-up so its failed dynamic import
 * does not trigger an automatic page reload. Returns an idempotent release
 * callback.
 */
export function holdSpeculativePreload(): () => void {
  speculativePreloads += 1;
  let released = false;
  return () => {
    if (released) return;
    released = true;
    speculativePreloads = Math.max(0, speculativePreloads - 1);
  };
}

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
    if (typeof caches !== "undefined") {
      const names = (await caches.keys()).filter((name) => name.startsWith(SHELL_CACHE_PREFIX));
      await Promise.allSettled(
        names.map(async (name) => {
          const cache = await caches.open(name);
          await cache.delete("/");
        }),
      );
    }
  } catch {
    // Without the Cache API (or a failed delete) the next ordinary visit may
    // reopen the old shell; the recovery itself still runs.
  }
  try {
    const registration = await navigator.serviceWorker?.getRegistration?.();
    void registration?.update?.().catch(() => undefined);
  } catch {
    // Service worker refresh is best-effort.
  }
}

function extractShellBuild(html: string): string | null {
  const match = BUILD_META.exec(html);
  const value = (match?.[1] ?? match?.[2] ?? "").trim();
  return value ? value : null;
}

async function fetchCurrentShellHtml(): Promise<string | null> {
  try {
    const response = await fetch(RECOVERY_PATH, { cache: "no-store", credentials: "same-origin" });
    if (!response.ok) return null;
    const type = (response.headers.get("content-type") ?? "").toLowerCase();
    if (!type.includes("text/html")) return null;
    const html = await response.text();
    return isShell(html) ? html : null;
  } catch {
    return null;
  }
}

async function isShellReachable(): Promise<boolean> {
  return (await fetchCurrentShellHtml()) !== null;
}

async function isHostReachable(): Promise<boolean> {
  try {
    const response = await fetch(HOST_PROBE_PATH, {
      cache: "no-store",
      credentials: "same-origin",
    });
    return response.ok;
  } catch {
    return false;
  }
}

function isOnline(target: Window): boolean {
  const nav = target.navigator ?? (typeof navigator !== "undefined" ? navigator : undefined);
  return nav?.onLine !== false;
}

function isHostPage(target: Window): boolean {
  const doc = target.document ?? (typeof document !== "undefined" ? document : undefined);
  const classes = doc?.documentElement?.classList;
  // The page is the Console now; an old deployment may still serve the Host one.
  return classes?.contains("console-page") === true || classes?.contains("host-page") === true;
}

function canRecordPreloadReload(target: Window, now: number): boolean {
  try {
    const raw = target.sessionStorage.getItem(PRELOAD_RELOAD_KEY);
    const last = raw === null ? null : Number(raw);
    return last === null || !Number.isFinite(last) || now - last >= PRELOAD_RELOAD_WINDOW_MS;
  } catch {
    return false;
  }
}

function recordPreloadReload(target: Window, now: number): boolean {
  try {
    target.sessionStorage.setItem(PRELOAD_RELOAD_KEY, String(now));
    return true;
  } catch {
    return false;
  }
}

const MAX_ATTEMPTED_BUILD_PAIRS = 16;

interface BuildPair {
  from: string;
  to: string;
}

function readAttemptedBuildPairs(target: Window): BuildPair[] {
  try {
    const raw = target.sessionStorage.getItem(OUTDATED_RELOAD_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as unknown;
    const list = Array.isArray(parsed) ? parsed : [parsed];
    return list.filter(
      (entry): entry is BuildPair =>
        typeof entry === "object" &&
        entry !== null &&
        typeof (entry as { from?: unknown }).from === "string" &&
        typeof (entry as { to?: unknown }).to === "string",
    );
  } catch {
    return [];
  }
}

function hasAttemptedBuildPair(target: Window, from: string, to: string): boolean {
  // Block both directions of any build pair already traversed in this tab so a
  // rolling deploy (Pod A <-> Pod B) cannot ping-pong back and forth.
  return readAttemptedBuildPairs(target).some(
    (pair) => (pair.from === from && pair.to === to) || (pair.from === to && pair.to === from),
  );
}

function recordBuildPairAttempt(target: Window, from: string, to: string): boolean {
  try {
    const existing = readAttemptedBuildPairs(target).filter(
      (pair) => !(pair.from === from && pair.to === to),
    );
    existing.push({ from, to });
    const bounded = existing.slice(-MAX_ATTEMPTED_BUILD_PAIRS);
    target.sessionStorage.setItem(OUTDATED_RELOAD_KEY, JSON.stringify(bounded));
    return true;
  } catch {
    return false;
  }
}

async function tryAutoReloadToBuild(
  expectedBuild: string | null,
  navigate: (url: string) => void,
  target: Window,
  beforeNavigate?: () => boolean,
): Promise<boolean> {
  const currentBuild = pageRelease();
  if (currentBuild === null) return false;
  if (expectedBuild !== null && expectedBuild === currentBuild) return false;
  if (expectedBuild !== null && hasAttemptedBuildPair(target, currentBuild, expectedBuild)) {
    return false;
  }
  const html = await fetchCurrentShellHtml();
  if (html === null) return false;
  const fetchedBuild = extractShellBuild(html);
  if (fetchedBuild === null || fetchedBuild === currentBuild) return false;
  if (expectedBuild !== null && fetchedBuild !== expectedBuild) return false;
  if (hasAttemptedBuildPair(target, currentBuild, fetchedBuild)) return false;
  if (beforeNavigate && !beforeNavigate()) return false;
  await forgetCachedShell();
  if (beforeNavigate && !beforeNavigate()) return false;
  if (!recordBuildPairAttempt(target, currentBuild, fetchedBuild)) return false;
  saveHandoff(location.hash);
  navigate(`${RECOVERY_PATH}?to=${encodeURIComponent(returnPath())}`);
  return true;
}

/**
 * Automatically navigates once to the Space's current shell after a protocol
 * version refusal, when `/api/shell` proves the Space serves a different build
 * matching what the WebSocket requested.
 *
 * Returns `false` (leaving `PageExpired` on screen for manual retry) when this
 * tab already traversed this build pair, when the Space is unreachable, or
 * during a rolling mixed-version window where HTTP and WebSocket briefly
 * disagree.
 */
export async function tryAutoReloadOutdatedShell(
  serverRelease: string | null,
  navigate: (url: string) => void = (url) => location.replace(url),
  target: Window = window,
  beforeNavigate?: () => boolean,
): Promise<boolean> {
  return tryAutoReloadToBuild(serverRelease, navigate, target, beforeNavigate);
}

/**
 * Automatically navigates to a newer compatible build at a safe moment when
 * `/api/shell` confirms the Space serves a different build than this tab and
 * this build pair has not already been traversed in this tab.
 */
export async function tryAutoReloadCompatibleShell(
  targetRelease: string | null,
  navigate: (url: string) => void = (url) => location.replace(url),
  target: Window = window,
  beforeNavigate?: () => boolean,
): Promise<boolean> {
  return tryAutoReloadToBuild(targetRelease, navigate, target, beforeNavigate);
}

/**
 * Drops every shell cache bucket so a user-requested reload starts from a
 * clean asset cache as well as a fresh HTML shell.
 */
async function deleteAllShellCaches(): Promise<void> {
  try {
    if (typeof caches !== "undefined") {
      const names = (await caches.keys()).filter((name) => name.startsWith(SHELL_CACHE_PREFIX));
      await Promise.allSettled(names.map((name) => caches.delete(name)));
    }
  } catch {
    // Best-effort cache cleanup; recovery navigation still proceeds.
  }
  try {
    const registration = await navigator.serviceWorker?.getRegistration?.();
    void registration?.update?.().catch(() => undefined);
  } catch {
    // Service worker refresh is best-effort.
  }
}

/** Options controlling how much local cache a shell reload clears first. */
export interface ReloadShellOptions {
  /**
   * Clear every `neha-shell-*` cache bucket and the persisted record cursor
   * before navigating. Auth cookies and user preferences remain intact.
   */
  resetCache?: boolean;
}

/**
 * Navigates to the client the Space serves now.
 *
 * The recovery entry replaces this one, so Back does not reopen the build the
 * reader just left. A failed read keeps this page.
 * @param navigate - how the page leaves; a replacing browser navigation by default.
 * @param options - pass `{ resetCache: true }` to clear local shell caches and
 *   the saved record cursor before navigating.
 * @returns whether the navigation started.
 */
export async function reloadToCurrentShell(
  navigate: (url: string) => void = (url) => location.replace(url),
  options?: ReloadShellOptions,
): Promise<boolean> {
  if (!(await isShellReachable())) return false;
  saveHandoff(location.hash);
  if (options?.resetCache) {
    await deleteAllShellCaches();
    clearCursor();
  } else {
    await forgetCachedShell();
  }
  navigate(`${RECOVERY_PATH}?to=${encodeURIComponent(returnPath())}`);
  return true;
}

/**
 * Verifies the Space is reachable, clears local shell caches and the saved
 * record cursor, and reloads to the Space's current shell without signing out.
 */
export function resetAndReloadApp(
  navigate: (url: string) => void = (url) => location.replace(url),
): Promise<boolean> {
  return reloadToCurrentShell(navigate, { resetCache: true });
}

/**
 * Reloads the page once after a user-triggered dynamic import failed and the
 * Space or Host is confirmed reachable.
 *
 * A deployment can retire an asset name while a page still asks for it.
 * Speculative warm-ups are ignored so background preloads never disturb the
 * reader; offline failures never drop the worker's cached shell or reload.
 * The worker's shell entry goes only after reachability is verified, and the
 * latch in the tab stops a chunk that stays broken from reloading in a loop.
 */
export function installPreloadReload(target: Window = window): void {
  let recovering = false;
  target.addEventListener("vite:preloadError", (event) => {
    if (speculativePreloads > 0 || recovering || !isOnline(target)) return;
    if (!canRecordPreloadReload(target, Date.now())) return;
    event.preventDefault();
    recovering = true;
    const probe = isHostPage(target) ? isHostReachable : isShellReachable;
    void probe()
      .then(async (reachable) => {
        if (!reachable) return;
        if (!recordPreloadReload(target, Date.now())) return;
        await forgetCachedShell();
        target.location.reload();
      })
      .finally(() => {
        recovering = false;
      });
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
