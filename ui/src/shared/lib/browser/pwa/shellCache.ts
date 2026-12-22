// The Space name reaches the installed shell through the document title and
// the manifest the worker caches. Those entries belong to the signed-in reader,
// so signing in, renaming the Space, or signing out drops them before the next
// navigation can read a stale name.

/** The worker's shell cache name prefix. */
export const SHELL_CACHE_PREFIX = "neha-shell-";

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
        await Promise.all([cache.delete("/"), cache.delete("/manifest.webmanifest")]);
      }),
    );
  } catch {
    // Best effort; the shell and manifest still refresh on their next visit.
  }
}
