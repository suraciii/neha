import type { ApprovalMode, Commands, InFlightMode, SpaceSettings } from "@/shared/api";
import type { SettingsState } from "../store";

export interface PreferencesSectionDeps {
  commands: Commands;
  patch: (values: Partial<SettingsState>) => void;
  state: SettingsState;
  readInFlightMode: () => Promise<void>;
  writeInFlightMode: (mode: InFlightMode) => Promise<void>;
  readApprovalMode: () => Promise<void>;
  writeApprovalMode: (mode: ApprovalMode) => Promise<void>;
}

export function createPreferencesSection(deps: PreferencesSectionDeps) {
  const { commands, patch, state } = deps;

  // Reads both preferences when the section opens. A failed read surfaces
  // through the dialog banner so the reader can reopen and retry instead of
  // trusting a default the server never confirmed.
  async function refreshPreferences(): Promise<void> {
    const [sending, approvals] = await Promise.allSettled([
      deps.readInFlightMode(),
      deps.readApprovalMode(),
    ]);
    const failed = [sending, approvals].find(
      (result): result is PromiseRejectedResult => result.status === "rejected",
    );
    if (failed) patch({ manageError: failed.reason });
  }

  async function setInFlightMode(mode: InFlightMode): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      // The shell arbitrates the answer: a newer streamed change wins.
      await deps.writeInFlightMode(mode);
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function setApprovalMode(mode: ApprovalMode): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      // The shell arbitrates the answer: a newer streamed change wins.
      await deps.writeApprovalMode(mode);
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function setStandingWorkPaused(value: boolean): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const answer = await commands.command<SpaceSettings>("space_update", {
        welcome_bot: state.welcomeBot,
        standing_work_paused: value,
      });
      patch({
        welcomeBot: answer.welcome_bot,
        standingWorkPaused: answer.standing_work_paused,
        allowPersonalProviders: answer.allow_personal_providers ?? state.allowPersonalProviders,
        managing: false,
      });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function setAllowPersonalProviders(value: boolean): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const answer = await commands.command<SpaceSettings>("space_update", {
        welcome_bot: state.welcomeBot,
        standing_work_paused: state.standingWorkPaused,
        allow_personal_providers: value,
      });
      patch({
        welcomeBot: answer.welcome_bot,
        standingWorkPaused: answer.standing_work_paused,
        allowPersonalProviders: answer.allow_personal_providers ?? value,
        managing: false,
      });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  return {
    refreshPreferences,
    setInFlightMode,
    setApprovalMode,
    setStandingWorkPaused,
    setAllowPersonalProviders,
  };
}
