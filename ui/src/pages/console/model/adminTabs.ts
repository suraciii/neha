//! The Administration tabs the Control Plane's capabilities offer.

import type { AdminTab, ConsoleAdminCapabilities } from "./hostTypes";

/** The visible Administration tabs, in the order the page shows them. */
export function adminTabs(capabilities: ConsoleAdminCapabilities | null | undefined): AdminTab[] {
  if (!capabilities) return [];
  const list: AdminTab[] = [];
  if (capabilities.account_invitations) list.push("invitations");
  if (capabilities.accounts) list.push("accounts");
  if (capabilities.spaces) list.push("spaces");
  if (capabilities.models) list.push("models");
  if (capabilities.plugins) list.push("plugins");
  if (capabilities.credits) list.push("credits");
  if (capabilities.admission && !capabilities.account_invitations) list.push("access");
  if (capabilities.system) list.push("system");
  return list;
}

/** The tab a requested Administration address falls back to. */
export function activeAdminTab(
  capabilities: ConsoleAdminCapabilities | null | undefined,
  requested: AdminTab,
): AdminTab {
  const tabs = adminTabs(capabilities);
  return tabs.includes(requested) ? requested : (tabs[0] ?? "accounts");
}

/** The first tab the capabilities offer, for an Administration address that names none. */
export function defaultAdminTab(
  capabilities: ConsoleAdminCapabilities | null | undefined,
): AdminTab {
  return adminTabs(capabilities)[0] ?? "accounts";
}
