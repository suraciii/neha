import { untrack } from "solid-js";
import type { SettingsState } from "@/pages/settings";
import type { ApprovalMode, Commands, InFlightMode } from "@/shared/api";

// Owns the two versioned preference arbiters and the settings patch function
// that invalidates them. A read or write applies its answer only when no newer
// change (a streamed event, another command, or a local save) landed while it
// ran.
export interface PreferenceDeps {
  commands: Commands;
  settings: () => SettingsState;
  setSettings: (update: (draft: SettingsState) => void) => void;
}

export function createPreferences(deps: PreferenceDeps) {
  // Moves whenever the recorded sending preference changes, so a read that
  // started before the change cannot put its older answer back.
  let inFlightModeVersion = 0;
  // The same guard for the recorded approval mode.
  let approvalModeVersion = 0;

  function updateSettings(patch: Partial<SettingsState>) {
    if (patch.inFlightMode !== undefined) inFlightModeVersion += 1;
    if (patch.approvalMode !== undefined) approvalModeVersion += 1;
    deps.setSettings((draft) => {
      Object.assign(draft, patch);
    });
  }

  function beginInFlightMode(): { version: number; before: InFlightMode } {
    return {
      version: ++inFlightModeVersion,
      before: untrack(() => deps.settings().inFlightMode),
    };
  }
  function settleInFlightMode(
    token: { version: number; before: InFlightMode },
    mode: InFlightMode,
  ) {
    if (
      token.version !== inFlightModeVersion ||
      untrack(() => deps.settings().inFlightMode) !== token.before
    ) {
      return;
    }
    updateSettings({ inFlightMode: mode });
  }
  // The startup read and the Sending section share this reader, so a delayed
  // answer from either cannot restore a preference a streamed change replaced.
  async function readInFlightMode(): Promise<void> {
    const token = beginInFlightMode();
    const answer = await deps.commands.command("preference_list");
    settleInFlightMode(token, answer.in_flight_mode);
  }
  // A write's answer is arbitrated the same way: a change recorded elsewhere
  // after the write was sent is newer than the write's own snapshot.
  async function writeInFlightMode(mode: InFlightMode): Promise<void> {
    const token = beginInFlightMode();
    const answer = await deps.commands.command("preference_set", {
      in_flight_mode: mode,
    });
    settleInFlightMode(token, answer.in_flight_mode);
  }

  function beginApprovalMode(): { version: number; before: ApprovalMode } {
    return {
      version: ++approvalModeVersion,
      before: untrack(() => deps.settings().approvalMode),
    };
  }
  function settleApprovalMode(
    token: { version: number; before: ApprovalMode },
    mode: ApprovalMode,
    autoReviewAvailable: boolean | null,
  ) {
    if (
      token.version !== approvalModeVersion ||
      untrack(() => deps.settings().approvalMode) !== token.before
    ) {
      return;
    }
    updateSettings({ approvalMode: mode, autoReviewAvailable });
  }
  // Settings reads the whole preference pair; each half settles under its own
  // version so one preference's change cannot restore the other's older value.
  async function readApprovalMode(): Promise<void> {
    const token = beginApprovalMode();
    const answer = await deps.commands.command("preference_list");
    settleApprovalMode(
      token,
      answer.approval_mode ?? "standard",
      answer.auto_review_available ?? null,
    );
  }
  async function writeApprovalMode(mode: ApprovalMode): Promise<void> {
    const token = beginApprovalMode();
    const answer = await deps.commands.command("preference_approval_mode_set", {
      approval_mode: mode,
    });
    settleApprovalMode(
      token,
      answer.approval_mode ?? mode,
      untrack(() => deps.settings().autoReviewAvailable),
    );
  }

  return {
    updateSettings,
    beginInFlightMode,
    settleInFlightMode,
    readInFlightMode,
    writeInFlightMode,
    beginApprovalMode,
    settleApprovalMode,
    readApprovalMode,
    writeApprovalMode,
  };
}
