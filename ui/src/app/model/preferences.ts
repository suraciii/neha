import { untrack } from "solid-js";
import type { SettingsState } from "@/pages/settings";
import type {
  ApprovalExceptionView,
  ApprovalMode,
  Commands,
  EffectiveReviewModel,
  InFlightMode,
} from "@/shared/api";

// Owns the two versioned preference arbiters and the settings patch function
// that invalidates them. A read or write applies its answer only when no newer
// change (a streamed event, another command, or a local save) landed while it
// ran.
export interface PreferenceDeps {
  commands: Commands;
  settings: () => SettingsState;
  setSettings: (update: (draft: SettingsState) => void) => void;
}

// The approval preferences arrive together in one answer, so they settle as
// one value: a mode change, a review Model change, and a read cannot leave the
// effective Model disagreeing with whether Auto review is available.
interface ApprovalPreferences {
  approvalMode: ApprovalMode;
  autoReviewAvailable: boolean | null;
  reviewModelConfigured: string | null;
  reviewModelEffective: EffectiveReviewModel | null;
  approvalExceptions: ApprovalExceptionView[];
}

// An older Space omits the review Model fields; the reader leaves them empty
// instead of inventing a choice or an effective Model.
function approvalPreferencesOf(answer: {
  approval_mode?: ApprovalMode;
  auto_review_available?: boolean;
  review_model_configured?: string | null;
  review_model_effective?: EffectiveReviewModel | null;
  approval_exceptions?: ApprovalExceptionView[] | null;
}): ApprovalPreferences {
  return {
    approvalMode: answer.approval_mode ?? "standard",
    autoReviewAvailable: answer.auto_review_available ?? null,
    reviewModelConfigured: answer.review_model_configured ?? null,
    reviewModelEffective: answer.review_model_effective ?? null,
    approvalExceptions: answer.approval_exceptions ?? [],
  };
}

export function createPreferences(deps: PreferenceDeps) {
  // Moves whenever the recorded sending preference changes, so a read that
  // started before the change cannot put its older answer back.
  let inFlightModeVersion = 0;
  // The same guard for the recorded approval mode.
  let approvalModeVersion = 0;
  // A review Model save reads the effective answer itself; a record event for
  // that same save must not start a competing read while the save is in flight.
  let reviewModelSaves = 0;
  // Coalesce concurrent `preference_list` reads (e.g. startup or Settings
  // opening both Sending and Approval sections together) into one WS command.
  let inFlightRead: ReturnType<Commands["command"]> | null = null;

  function fetchPreferences(): Promise<Awaited<ReturnType<typeof readPreferenceCommand>>> {
    if (inFlightRead !== null) {
      return inFlightRead as Promise<Awaited<ReturnType<typeof readPreferenceCommand>>>;
    }
    const request = readPreferenceCommand().finally(() => {
      if (inFlightRead === request) inFlightRead = null;
    });
    inFlightRead = request;
    return request;
  }

  function readPreferenceCommand() {
    return deps.commands.command("preference_list");
  }

  function updateSettings(patch: Partial<SettingsState>) {
    if (patch.inFlightMode !== undefined) {
      inFlightModeVersion += 1;
      inFlightRead = null;
    }
    if (
      patch.approvalMode !== undefined ||
      patch.autoReviewAvailable !== undefined ||
      patch.reviewModelConfigured !== undefined ||
      patch.reviewModelEffective !== undefined ||
      patch.approvalExceptions !== undefined
    ) {
      approvalModeVersion += 1;
      inFlightRead = null;
    }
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
    const answer = await fetchPreferences();
    settleInFlightMode(token, answer.in_flight_mode);
  }
  // A write's answer is arbitrated the same way: a change recorded elsewhere
  // after the write was sent is newer than the write's own snapshot.
  async function writeInFlightMode(mode: InFlightMode): Promise<void> {
    inFlightRead = null;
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
    next: ApprovalPreferences,
  ) {
    if (
      token.version !== approvalModeVersion ||
      untrack(() => deps.settings().approvalMode) !== token.before
    ) {
      return;
    }
    updateSettings(next);
  }
  // Settings reads the whole preference pair; each half settles under its own
  // version so one preference's change cannot restore the other's older value.
  async function readApprovalMode(): Promise<void> {
    const token = beginApprovalMode();
    const answer = await fetchPreferences();
    settleApprovalMode(token, approvalPreferencesOf(answer));
  }
  // Reads both preferences in one `preference_list` round trip, settling each
  // under its own version token.
  async function readPreferences(): Promise<void> {
    const inFlightToken = beginInFlightMode();
    const approvalToken = beginApprovalMode();
    const answer = await fetchPreferences();
    settleInFlightMode(inFlightToken, answer.in_flight_mode);
    settleApprovalMode(approvalToken, approvalPreferencesOf(answer));
  }
  async function writeApprovalMode(mode: ApprovalMode): Promise<void> {
    inFlightRead = null;
    const token = beginApprovalMode();
    const answer = await deps.commands.command("preference_approval_mode_set", {
      approval_mode: mode,
    });
    settleApprovalMode(token, {
      approvalMode: answer.approval_mode ?? mode,
      autoReviewAvailable: untrack(() => deps.settings().autoReviewAvailable),
      reviewModelConfigured: untrack(() => deps.settings().reviewModelConfigured),
      reviewModelEffective: untrack(() => deps.settings().reviewModelEffective),
      approvalExceptions: untrack(() => deps.settings().approvalExceptions),
    });
  }
  // The Space's review Model answer names only the choice; the effective Model
  // and availability come from the same read the settings page already uses,
  // so a save lands with the Model that will really review.
  async function writeReviewModel(model: string | null): Promise<void> {
    inFlightRead = null;
    const token = beginApprovalMode();
    reviewModelSaves += 1;
    try {
      await deps.commands.command("space_review_model_set", { model });
      try {
        const answer = await deps.commands.command("preference_list");
        settleApprovalMode(token, approvalPreferencesOf(answer));
      } catch {
        // The choice is saved; a failed refresh must not roll the picker back.
        // The next Settings read fills the effective Model again.
        if (token.version === approvalModeVersion) {
          updateSettings({ reviewModelConfigured: model });
        }
      }
    } finally {
      reviewModelSaves -= 1;
    }
  }
  // Another client's review Model change re-reads the approval preferences.
  // The local save's own answer is authoritative while it is in flight.
  async function refreshApprovalPreferences(): Promise<void> {
    if (reviewModelSaves > 0) return;
    inFlightRead = null;
    await readApprovalMode();
  }

  // Invalidate any in-flight preference read or write when leaving the
  // session so a late answer cannot leak into the reset Settings store.
  function reset(): void {
    inFlightModeVersion += 1;
    approvalModeVersion += 1;
    inFlightRead = null;
  }

  return {
    updateSettings,
    readPreferences,
    readInFlightMode,
    writeInFlightMode,
    readApprovalMode,
    writeApprovalMode,
    writeReviewModel,
    refreshApprovalPreferences,
    reset,
  };
}
