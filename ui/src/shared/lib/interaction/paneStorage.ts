// Shared storage for the client's resizable columns (Roster, Inspector panel,
// and Workspace right dock). Every writer merges its own fields against the
// latest stored JSON so resizing a Thread or Page never clobbers a saved
// Roster or Overview width.

export const PANE_WIDTH_STORAGE_KEY = "neha.pane-widths.v1";

/** The parts of Storage this module reads, so a test can supply its own. */
export type PaneStorage = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export interface StoredPaneWidths {
  roster?: number;
  panel?: number;
  workspace?: number;
  rosterCollapsed?: boolean;
}

const WIDTH_KEYS = ["roster", "panel", "workspace"] as const;

export function parseStoredPaneWidths(raw: string | null): StoredPaneWidths {
  if (raw === null) return {};
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed === null || typeof parsed !== "object") return {};
    const record = parsed as Record<string, unknown>;
    const widths: StoredPaneWidths = {};
    for (const key of WIDTH_KEYS) {
      const value = record[key];
      if (typeof value === "number" && Number.isFinite(value) && value > 0) {
        widths[key] = Math.round(value);
      }
    }
    if (record.rosterCollapsed === true) widths.rosterCollapsed = true;
    return widths;
  } catch {
    return {};
  }
}

/** localStorage, or null where a browser forbids reading it. */
export function browserPaneStorage(): PaneStorage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

export function readStoredPaneWidths(
  storage: PaneStorage | null,
  key: string = PANE_WIDTH_STORAGE_KEY,
): StoredPaneWidths {
  if (storage === null) return {};
  try {
    return parseStoredPaneWidths(storage.getItem(key));
  } catch {
    return {};
  }
}

export function mergeStoredPaneWidths(
  storage: PaneStorage | null,
  patch: Partial<StoredPaneWidths>,
  key: string = PANE_WIDTH_STORAGE_KEY,
): StoredPaneWidths {
  const current = readStoredPaneWidths(storage, key);
  const next: StoredPaneWidths = { ...current, ...patch };
  for (const field of WIDTH_KEYS) {
    if (next[field] === undefined) delete next[field];
  }
  if (next.rosterCollapsed !== true) delete next.rosterCollapsed;
  if (storage !== null) {
    try {
      if (
        next.roster === undefined &&
        next.panel === undefined &&
        next.workspace === undefined &&
        next.rosterCollapsed !== true
      ) {
        storage.removeItem(key);
      } else {
        storage.setItem(key, JSON.stringify(next));
      }
    } catch {
      // A browser that refuses storage keeps the width for this visit.
    }
  }
  return next;
}
