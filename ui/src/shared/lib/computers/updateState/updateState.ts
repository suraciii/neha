// User-facing update state for Local Computers: the words for a status, the
// reasons behind it, readable capability names, and the browser preference
// that hides one available-update hint. No protocol or channel number appears
// here or in the copy this module reads.
import type {
  Computer,
  ComputerFeature,
  ComputerUpdateNotice,
  ComputerUpdateStatus,
} from "@/shared/api";
import { t } from "@/shared/i18n";

export interface ComputerUpdateIdentity {
  computerId: string;
  targetVersion?: string | null;
  targetBuildId?: string | null;
}

// The identity of one Computer's current update target. A hint is ignored for
// this exact target only: a newer target version or build shows the hint again.
export function computerUpdateIdentityOf(
  computer: Pick<Computer, "id" | "update_target_version" | "update_target_build_id">,
): ComputerUpdateIdentity {
  return {
    computerId: computer.id,
    targetVersion: computer.update_target_version ?? null,
    targetBuildId: computer.update_target_build_id ?? null,
  };
}

export function computerUpdateIdentityOfNotice(
  notice: Pick<ComputerUpdateNotice, "computer_id" | "target_version" | "target_build_id">,
): ComputerUpdateIdentity {
  return {
    computerId: notice.computer_id,
    targetVersion: notice.target_version ?? null,
    targetBuildId: notice.target_build_id ?? null,
  };
}

// The readable status word for an update state, or null for an ordinary
// up-to-date Computer whose word comes from its connection state.
export function computerUpdateStatusLabel(
  status: ComputerUpdateStatus | null | undefined,
): string | null {
  if (status === "update_available") return t("computer.update.status.updateAvailable");
  if (status === "update_required") return t("computer.update.status.updateRequired");
  if (status === "space_outdated") return t("computer.update.status.spaceOutdated");
  if (status === "updating") return t("computer.update.status.updating");
  return null;
}

// Whether the state is a blocking update state: the Computer cannot work
// until it or its Space updates, and the state word replaces a plain Online or
// Offline word.
export function computerUpdateBlocksConnection(
  status: ComputerUpdateStatus | null | undefined,
): boolean {
  return status === "update_required" || status === "space_outdated";
}

// One capability name, in plain User words.
export function computerFeatureLabel(feature: ComputerFeature): string {
  if (feature === "computer_mcp") return t("computer.update.feature.computerMcp");
  if (feature === "workspace_management") {
    return t("computer.update.feature.workspaceManagement");
  }
  if (feature === "append_file") return t("computer.update.feature.appendFile");
  return t("computer.update.feature.remoteUpdate");
}

// A stable-order sentence fragment naming every capability a version lacks,
// or null when nothing is missing.
export function missingCapabilitiesSummary(
  features: readonly ComputerFeature[] | null | undefined,
): string | null {
  const labels = (features ?? []).map(computerFeatureLabel);
  if (labels.length === 0) return null;
  return labels.join(t("computer.update.listSeparator"));
}

// What one missing capability means for its own feature block, consistent
// with the update notice that lists it.
export function missingCapabilityExplanation(feature: ComputerFeature): string {
  if (feature === "computer_mcp") return t("computer.update.missing.computerMcp");
  if (feature === "workspace_management") {
    return t("computer.update.missing.workspaceManagement");
  }
  if (feature === "append_file") return t("computer.update.missing.appendFile");
  return t("computer.update.missing.remoteUpdate");
}

// Why a Computer is not connected right now, when its update state explains
// it better than a plain disconnect. Returns null for an up-to-date offline
// Computer so the caller can use the plain not-connected reason.
export function computerUpdateReason(
  status: ComputerUpdateStatus | null | undefined,
): string | null {
  if (status === "update_required") return t("computer.update.reason.updateRequired");
  if (status === "space_outdated") return t("computer.update.reason.spaceOutdated");
  if (status === "updating") return t("computer.update.reason.updating");
  return null;
}

// The soft hint for an online Computer with an update available, naming the
// capabilities that wait for it when any are known.
export function computerUpdateAvailableHint(
  features: readonly ComputerFeature[] | null | undefined,
): string {
  const missing = missingCapabilitiesSummary(features);
  return missing === null
    ? t("computer.update.reason.updateAvailable")
    : t("computer.update.reason.updateAvailableMissing", { features: missing });
}

const IGNORED_UPDATE_PREFIX = "neha.computerUpdate.ignored";

// The per-target key a hidden UpdateAvailable hint writes. The three parts
// keep one update message from hiding a different Computer or a newer target.
export function computerUpdateIgnoreKey(identity: ComputerUpdateIdentity): string {
  return [
    IGNORED_UPDATE_PREFIX,
    encodeURIComponent(identity.computerId),
    encodeURIComponent(identity.targetVersion ?? ""),
    encodeURIComponent(identity.targetBuildId ?? ""),
  ].join(":");
}

function updateStorage(): Storage | null {
  return typeof window === "undefined" ? null : window.localStorage;
}

// Whether the User hid this exact available-update hint. Only UpdateAvailable
// calls this; UpdateRequired is never hideable.
export function isComputerUpdateIgnored(identity: ComputerUpdateIdentity): boolean {
  try {
    return updateStorage()?.getItem(computerUpdateIgnoreKey(identity)) === "1";
  } catch {
    return false;
  }
}

export function ignoreComputerUpdate(identity: ComputerUpdateIdentity): void {
  try {
    updateStorage()?.setItem(computerUpdateIgnoreKey(identity), "1");
  } catch {
    // A browser that refuses storage still streams without the preference.
  }
}
