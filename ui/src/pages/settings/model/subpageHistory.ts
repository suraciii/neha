//! Phone history entries for Settings subpages.
//!
//! The Settings dialog is one history step of the phone's route; a subpage that
//! opens inside a section gets its own step so the system Back steps one page
//! back before closing the dialog. The marker rides beside the route's Screen
//! fields, so the Android shell still treats every entry as inside the app.

export type SettingsSubpageDepth = 1 | 2;

interface SettingsSubpageMarker {
  session: string;
  depth: SettingsSubpageDepth;
}

const SUBPAGE_KEY = "nehaSettingsSubpage";

/** One dialog opening's identity, so a stale entry never drives a later visit. */
export function newSettingsSubpageSession(): string {
  return globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2);
}

/** The subpage depth the current history entry records for this session, or 0. */
export function recordedSettingsSubpage(state: unknown, session: string): SettingsSubpageDepth | 0 {
  if (typeof state !== "object" || state === null) return 0;
  const marker = (state as Record<string, unknown>)[SUBPAGE_KEY] as
    | Partial<SettingsSubpageMarker>
    | undefined;
  if (marker === null || typeof marker !== "object") return 0;
  if (marker.session !== session) return 0;
  return marker.depth === 1 || marker.depth === 2 ? marker.depth : 0;
}

/** Pushes a copy of the route's current entry marked with this page's depth. */
export function pushSettingsSubpage(session: string, depth: SettingsSubpageDepth): void {
  window.history.pushState(
    {
      ...((window.history.state ?? {}) as Record<string, unknown>),
      [SUBPAGE_KEY]: { session, depth } satisfies SettingsSubpageMarker,
    },
    "",
  );
}
