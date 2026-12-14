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
import type { AdminTab } from "./hostTypes";

export { isConsolePath, isLegacyConsolePath };

/** The Console's four sections, in navigation order. */
export type ConsoleSection = "spaces" | "invitations" | "account" | "admin";

const SECTIONS: ReadonlySet<string> = new Set(["spaces", "invitations", "account", "admin"]);

const ADMIN_TABS: ReadonlySet<string> = new Set([
  "invitations",
  "access",
  "accounts",
  "spaces",
  "models",
  "credits",
  "system",
]);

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
