// The Space name reaches the installed shell through the document title and
// the manifest the worker caches. Those entries belong to the signed-in reader,
// so signing in, renaming the Space, or signing out drops them before the next
// navigation can read a stale name.

import { browserLocation } from "../../navigation/navigation";

/** The worker's shell cache name prefix. */
export const SHELL_CACHE_PREFIX = "neha-shell-";
// A tab that reloaded once to leave a stale signed-in shell must not reload
// again on the same answer if the browser could not drop the cached page.
const SHELL_RESET_KEY = "neha.pwa-shell-reset";
const SHELL_RESET_WINDOW_MS = 10_000;

/**
 * Drops the cached `/` shell and `/manifest.webmanifest` entries, so the next
 * navigation or install reads the Space's current page and name.
 *
 * A browser without the Cache API, or a failed delete, is ignored: the worker
 * still revalidates the entry on the next visit.
 */
export async function clearPwaShellCache(): Promise<void> {
  try {
    if (typeof caches === "undefined") return;
    const names = (await caches.keys()).filter((name) => name.startsWith(SHELL_CACHE_PREFIX));
    await Promise.allSettled(
      names.map(async (name) => {
        const cache = await caches.open(name);
        // The worker caches a manifest fetched with the browser's Cookie
        // header; matching that request against a headerless key needs
        // ignoreVary or the cookie-scoped entry would stay behind.
        await Promise.all([
          cache.delete("/", { ignoreVary: true }),
          cache.delete("/manifest.webmanifest", { ignoreVary: true }),
        ]);
      }),
    );
  } catch {
    // Best effort; the shell and manifest still refresh on their next visit.
  }
}

/** Keeps the open document's Home Screen title in step with a live rename or sign-out. */
export function syncPwaSpaceName(name: string): void {
  if (typeof document === "undefined") return;
  const meta = document.querySelector<HTMLMetaElement>('meta[name="apple-mobile-web-app-title"]');
  meta?.setAttribute("content", name);
}

/**
 * Handles a Space that answers 401 when the open document came from a cached
 * signed-in shell.
 *
 * The worker may still serve the cached `/` shell while the session has ended;
 * dropping the cache fixes the next navigation, but the parsed document keeps
 * that Space's name until it is replaced. Reload once so WebKit reads the
 * signed-out HTML again. A per-tab window prevents a reload loop when the
 * browser cannot drop the cache; in that case the open document falls back to
 * the static name instead.
 */
export async function resetPwaShellAfterSignedOut(): Promise<boolean> {
  await clearPwaShellCache();
  if (typeof document === "undefined") return false;
  const meta = document.querySelector<HTMLMetaElement>('meta[name="apple-mobile-web-app-title"]');
  const content = meta?.getAttribute("content")?.trim() ?? "";
  if (meta === null || content === "" || content === "Neha") return false;
  try {
    const now = Date.now();
    const stored = sessionStorage.getItem(SHELL_RESET_KEY);
    const last = stored === null ? null : Number(stored);
    if (last !== null && Number.isFinite(last) && now - last < SHELL_RESET_WINDOW_MS) {
      syncPwaSpaceName("Neha");
      return false;
    }
    sessionStorage.setItem(SHELL_RESET_KEY, String(now));
  } catch {
    // Without tab storage a reload could loop; settle the open title instead.
    syncPwaSpaceName("Neha");
    return false;
  }
  browserLocation.replace(`${location.pathname}${location.search}${location.hash}`);
  return true;
}
