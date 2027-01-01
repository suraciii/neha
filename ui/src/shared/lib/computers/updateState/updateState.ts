// User-facing update state for Local Computers: the words for a status, the
// reasons behind it, readable capability names, and the browser preference
// that hides one available-update hint. No protocol or channel number appears
// here or in the copy this module reads.
import type {
  Computer,
  ComputerFeature,
  ComputerUpdateNotice,
  ComputerUpdatePolicy,
  ComputerUpdateProgress,
  ComputerUpdateStatus,
  UpdateStage,
  UpdateUnavailableReason,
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
  if (feature === "document_engine") return t("computer.update.feature.documentEngine");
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
  if (feature === "document_engine") return t("computer.update.missing.documentEngine");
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

// Whether an update stage ends the Computer's report.
export function isTerminalUpdateStage(stage: UpdateStage): boolean {
  return stage === "succeeded" || stage === "rolled_back" || stage === "failed";
}

// What one in-flight stage is doing, in the reader's language, with the
// percentage the Computer reported when it sent one. Only an in-flight stage
// is named here; a terminal one is an outcome, not progress.
export function computerUpdateProgressText(
  progress: ComputerUpdateProgress | null | undefined,
): string | null {
  if (progress === null || progress === undefined || isTerminalUpdateStage(progress.stage)) {
    return null;
  }
  const stage = computerUpdateStageLabel(progress.stage);
  const pct = progress.progress_pct;
  return typeof pct === "number"
    ? t("computer.update.progress.withPercent", { stage, pct })
    : stage;
}

// The word for one stage, in the reader's language.
export function computerUpdateStageLabel(stage: UpdateStage): string {
  switch (stage) {
    case "queued":
      return t("computer.update.progress.queued");
    case "waiting_for_idle":
      return t("computer.update.progress.waitingForIdle");
    case "downloading":
      return t("computer.update.progress.downloading");
    case "verifying":
      return t("computer.update.progress.verifying");
    case "installing":
      return t("computer.update.progress.installing");
    case "restarting":
      return t("computer.update.progress.restarting");
    case "succeeded":
      return t("computer.update.outcome.succeeded");
    case "rolled_back":
      return t("computer.update.outcome.rolledBack");
    case "failed":
      return t("computer.update.outcome.failed");
  }
}

// The Space words a failure in a sentence the daemon chose. The daemon already
// scrubs paths and URLs before it reports; this is the client's own restraint,
// so a message that slipped through is still shown short and without a host
// path or address.
const MAX_UPDATE_MESSAGE_CHARS = 200;
const MESSAGE_PATH_OR_URL =
  /(?:[a-zA-Z][a-zA-Z0-9+.-]*:\/\/[^\s"'`]+|(?<![\w.-])\/[^\s"'`)\]}]+|~\/[^\s"'`]+|[A-Za-z]:\\[^\s"'`]+)/g;

export function sanitizeComputerUpdateMessage(raw: string | null | undefined): string | null {
  const text = raw?.trim();
  if (text === undefined || text === "") return null;
  const cleaned = text
    .replace(/\p{Cc}+/gu, " ")
    .replace(MESSAGE_PATH_OR_URL, "")
    .replace(/\s{2,}/g, " ")
    .trim();
  if (cleaned === "") return null;
  return cleaned.length > MAX_UPDATE_MESSAGE_CHARS
    ? `${cleaned.slice(0, MAX_UPDATE_MESSAGE_CHARS)}…`
    : cleaned;
}

// The detail a terminal failure or rollback carried, when it carried one.
export function computerUpdateMessage(
  progress: ComputerUpdateProgress | null | undefined,
): string | null {
  if (progress === null || progress === undefined || !isTerminalUpdateStage(progress.stage)) {
    return null;
  }
  return sanitizeComputerUpdateMessage(progress.message);
}

// A view's update outcome, when its own facts settle one: a reported terminal
// stage, or an update that is no longer in flight. A Computer the Space reads
// as current counts as updated; one that trails the Space again without a
// reported failure, or went offline, did not finish; one still updating has
// no outcome yet.
export type ComputerUpdateOutcome =
  "succeeded" | "rolled_back" | "failed" | "handed_off" | "unfinished" | "timeout";

// A legacy Desktop shell without remote install stops at Installing and hands
// the update off; the Space settles it as handed off while keeping that last
// progress and handoff message. The Computer's normal connection state is
// authoritative again; this is not a successful install or a failed one.
export function computerUpdateHandedOff(
  computer: Pick<Computer, "update_status" | "update_capability" | "update_progress">,
): boolean {
  return (
    computer.update_capability?.kind === "desktop_app" &&
    computer.update_progress?.stage === "installing" &&
    computer.update_status !== "updating"
  );
}

export function computerUpdateOutcomeOf(
  computer: Pick<Computer, "update_status" | "update_capability" | "update_progress">,
): Exclude<ComputerUpdateOutcome, "timeout"> | null {
  if (computerUpdateHandedOff(computer)) return "handed_off";
  const stage = computer.update_progress?.stage;
  if (stage === "succeeded") return "succeeded";
  if (stage === "rolled_back") return "rolled_back";
  if (stage === "failed") return "failed";
  if (computer.update_status === "updating") return null;
  if (computer.update_status === "up_to_date") return "succeeded";
  return "unfinished";
}

// Whether a Local Computer's owner may start its update from here: the
// machine is theirs, it is Local and online, an update waits for it, and its
// daemon can replace itself. A Desktop-managed or manual-only machine has no
// one-click path, so it never shows the control.
export function canApplyComputerUpdate(
  computer: Pick<
    Computer,
    "kind" | "owner" | "online" | "update_status" | "update_capability" | "update_progress"
  >,
  accountId: string,
): boolean {
  if (computer.kind !== "local" || computer.owner !== accountId) return false;
  if (
    computer.update_status !== "update_available" &&
    computer.update_status !== "update_required"
  ) {
    return false;
  }
  const capability = computer.update_capability?.kind;
  const remoteApplicable = capability === "one_click" || capability === "desktop_app";
  if (!remoteApplicable) return false;
  // A Computer on the update-only maintenance channel reports `online: false`
  // with `update_status: "update_required"` and its live update capability;
  // legacy or disconnected machines carry `manual_only` or no capability.
  if (computer.online !== true && computer.update_status !== "update_required") {
    return false;
  }
  // An update the Space still tracks leaves no room for a second one. A
  // handed-off Desktop update keeps its last `installing` progress after the
  // Space stops tracking it, so exempt it here to allow retrying.
  if (
    computer.update_progress &&
    !isTerminalUpdateStage(computer.update_progress.stage) &&
    !computerUpdateHandedOff(computer)
  ) {
    return false;
  }
  return true;
}

// Whether a Local Computer's owner chooses how the Space updates it. The
// choice only means something for a daemon that can replace itself, or to
// revert an already-persisted `auto` policy back to `ask`.
export function canEditComputerUpdatePolicy(
  computer: Pick<Computer, "kind" | "owner" | "update_capability" | "update_policy">,
  accountId: string,
): boolean {
  return (
    computer.kind === "local" &&
    computer.owner === accountId &&
    (computer.update_capability?.kind === "one_click" || computer.update_policy === "auto")
  );
}

// The policy in effect. A record written before the choice existed, and a
// reader the Space did not show it to, both read as the default: ask first.
export function effectiveComputerUpdatePolicy(
  computer: Pick<Computer, "update_policy">,
): ComputerUpdatePolicy {
  return computer.update_policy === "auto" ? "auto" : "ask";
}

// Why a Local Computer can only be updated by hand, in the reader's language.
export function computerManualOnlyReason(reason: UpdateUnavailableReason): string {
  switch (reason) {
    case "package_manager":
      return t("computer.update.manual.packageManager");
    case "read_only_binary":
      return t("computer.update.manual.readOnlyBinary");
    case "dev_build":
      return t("computer.update.manual.devBuild");
    case "unsupported_platform":
      return t("computer.update.manual.unsupportedPlatform");
    case "legacy_daemon":
      return t("computer.update.manual.legacyDaemon");
  }
}

// The command that updates this installation by hand, when one exists on the
// machine. Only a daemon that already knows it cannot replace itself ships
// the update command; one too old to receive a remote update ships none, and a
// package manager owns its own.
export function computerManualUpdateCommand(reason: UpdateUnavailableReason): string | null {
  return reason === "read_only_binary" ? "neha update" : null;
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
