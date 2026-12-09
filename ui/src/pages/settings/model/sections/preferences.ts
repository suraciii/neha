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

  // Reads how this User's Messages behave while a Run works. The section
  // reads it when it opens, so the rest of the dialog never waits for it.
  async function refreshSendingPreference(): Promise<void> {
    try {
      await deps.readInFlightMode();
    } catch {
      // A failed read keeps the value the page already shows.
    }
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
    refreshSendingPreference,
    setInFlightMode,
    setApprovalMode,
    setStandingWorkPaused,
    setAllowPersonalProviders,
  };
}
