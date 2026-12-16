//! Reading and writing the Console's address.
//!
//! The Console serves Hosted Deployments on `/console` and its sections at
//! `/console/spaces`, `/console/invitations`, `/console/account`, and
//! `/console/admin`. The paths earlier releases used (`/admin*`, `/account`,
//! `/your-spaces`) keep working: each one is replaced with its Console address
//! while keeping the query and fragment a sign-in callback carries.
//
// A Space's own pages keep their address. `/settings` and its sections belong
// to the Space view, never the Console.

import { isConsolePath, isLegacyConsolePath } from "@/shared/lib/navigation";
import type { AdminTab, ConsoleSection } from "./hostTypes";

export type { ConsoleSection };
export { isConsolePath, isLegacyConsolePath };

const SECTIONS: ReadonlySet<string> = new Set(["spaces", "invitations", "account", "admin"]);

const ADMIN_TABS: ReadonlySet<string> = new Set([
  "invitations",
  "access",
  "accounts",
  "spaces",
  "models",
  "plugins",
  "credits",
  "system",
]);

const CONSOLE_SURFACE = "console";

/**
 * The Console's own history state.
 *
 * The Android shell reads it to decide whether Back steps inside the Console
 * or leaves it: `step` is monotonic within the document and only a push moves
 * it forward, while `entry` records once whether the Console document was
 * opened with another document behind it (for example the Space root). Only
 * the first Console write of a document seeds the state; later replaces keep
 * the step and every entry keeps the same entry metadata.
 */
export interface ConsoleHistoryState {
  surface: typeof CONSOLE_SURFACE;
  step: number;
  /**
   * Whether this Console document was opened with another document behind it.
   * This is document-entry heuristic metadata for diagnostics and shells; the
   * Android shell currently reads only `surface` and `step` (plus the WebView's
   * cross-document `canGoBack`) and does not consume `entry`.
   */
  entry: boolean;
}

let entryCaptured = false;
let entryHasPreviousDocument = false;

function isConsoleHistoryState(value: unknown): value is ConsoleHistoryState {
  if (typeof value !== "object" || value === null) return false;
  const state = value as Partial<ConsoleHistoryState>;
  return (
    state.surface === CONSOLE_SURFACE &&
    typeof state.step === "number" &&
    Number.isFinite(state.step) &&
    typeof state.entry === "boolean"
  );
}

function currentConsoleState(): ConsoleHistoryState | null {
  return isConsoleHistoryState(window.history.state) ? window.history.state : null;
}

// Captured once, before the Console writes any route state: whether this
// Console document has another document behind it. The value is cross-document
// entry metadata for the shell and never changes after the first capture.
function consoleEntry(): boolean {
  if (!entryCaptured) {
    entryCaptured = true;
    entryHasPreviousDocument = window.history.length > 1;
  }
  return entryHasPreviousDocument;
}

function currentAddress(): string {
  return `${window.location.pathname}${window.location.search}${window.location.hash}`;
}

/**
 * Seeds the Console's history state before its first route write.
 *
 * A reload keeps the state the entry already recorded, so the existing step
 * and entry metadata survive; a first visit writes step 0 and the captured
 * entry flag in place without adding a history entry.
 */
export function seedConsoleHistory(): void {
  const existing = currentConsoleState();
  if (existing !== null) {
    if (!entryCaptured) {
      entryCaptured = true;
      entryHasPreviousDocument = existing.entry;
    }
    return;
  }
  window.history.replaceState(
    { surface: CONSOLE_SURFACE, step: 0, entry: consoleEntry() } satisfies ConsoleHistoryState,
    "",
    currentAddress(),
  );
}

/** Replaces the current Console entry, keeping its step and entry metadata. */
export function replaceConsoleHistory(path: string): void {
  const current = currentConsoleState();
  const state: ConsoleHistoryState = {
    surface: CONSOLE_SURFACE,
    step: current?.step ?? 0,
    entry: current?.entry ?? consoleEntry(),
  };
  window.history.replaceState(state, "", path);
}

/**
 * Pushes a Console entry one step deeper than the current Console entry. A
 * state that is not the Console's starts over at step 1 so the sequence never
 * runs backward.
 */
export function pushConsoleHistory(path: string): void {
  const current = currentConsoleState();
  const state: ConsoleHistoryState = {
    surface: CONSOLE_SURFACE,
    step: current === null ? 1 : current.step + 1,
    entry: current?.entry ?? consoleEntry(),
  };
  window.history.pushState(state, "", path);
}

/** The Console section for the current path, or null for any other page. */
export interface ConsoleAddress {
  /** The section the path names; null for `/console` or an unknown section. */
  section: ConsoleSection | null;
  /** The Administration tab the path names, when the section is `admin`. */
  adminTab: AdminTab | null;
  /** The Console address an earlier path maps to, query and fragment kept. */
  canonical: string | null;
}

function trimmedPath(): string {
  return window.location.pathname.replace(/\/+$/, "") || "/";
}

function adminTab(segment: string | undefined): AdminTab | null {
  return segment !== undefined && ADMIN_TABS.has(segment) ? (segment as AdminTab) : null;
}

function canonicalAt(section: ConsoleSection, tab: AdminTab | null): string {
  const path = tab === null ? `/console/${section}` : `/console/${section}/${tab}`;
  return `${path}${window.location.search}${window.location.hash}`;
}

/** The Console address one section shows. */
export function consoleHref(section: ConsoleSection, tab: AdminTab | null = null): string {
  return tab === null ? `/console/${section}` : `/console/${section}/${tab}`;
}

/** Reads the current address as a Console path or an earlier one. */
export function readConsoleAddress(): ConsoleAddress {
  const path = trimmedPath();
  if (path === "/admin" || path.startsWith("/admin/")) {
    const tab = adminTab(path === "/admin" ? undefined : path.slice("/admin/".length));
    return {
      section: "admin",
      adminTab: tab,
      canonical: canonicalAt("admin", tab),
    };
  }
  if (path === "/account") {
    return { section: "account", adminTab: null, canonical: canonicalAt("account", null) };
  }
  if (path === "/your-spaces") {
    return { section: "spaces", adminTab: null, canonical: canonicalAt("spaces", null) };
  }
  if (path === "/console") {
    return { section: null, adminTab: null, canonical: null };
  }
  if (path.startsWith("/console/")) {
    const [name, tab] = path.slice("/console/".length).split("/");
    if (name === "admin") {
      return { section: "admin", adminTab: adminTab(tab), canonical: null };
    }
    if (name !== undefined && SECTIONS.has(name)) {
      return { section: name as ConsoleSection, adminTab: null, canonical: null };
    }
    // An unknown section resolves to the Deployment's default section once the
    // Control Plane's capabilities answer.
    return { section: null, adminTab: null, canonical: null };
  }
  return { section: null, adminTab: null, canonical: null };
}

/** The Console section a bare `/console` or `/` opens. */
export function ownsBareConsolePath(): boolean {
  const path = trimmedPath();
  return path === "/" || path === "/console";
}
