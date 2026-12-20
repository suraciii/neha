import type { ApprovalExceptionView, ApprovalMode, Commands, InFlightMode } from "@/shared/api";
import type { SettingsState } from "../store";

export interface PreferencesSectionDeps {
  commands: Commands;
  patch: (values: Partial<SettingsState>) => void;
  beginWrite: () => (reason: unknown) => void;
  capturePane: () => () => boolean;
  state: SettingsState;
  readInFlightMode: () => Promise<void>;
  writeInFlightMode: (mode: InFlightMode) => Promise<void>;
  readApprovalMode: () => Promise<void>;
  writeApprovalMode: (mode: ApprovalMode) => Promise<void>;
  writeReviewModel: (model: string | null) => Promise<void>;
}

export function createPreferencesSection(deps: PreferencesSectionDeps) {
  const { commands, patch, state } = deps;

  // Reads both preferences when the section opens, including the approval
  // exceptions that arrive with the approval preference. A failed read
  // surfaces through the dialog banner so the reader can reopen and retry
  // instead of trusting a default the server never confirmed.
  async function refreshPreferences(): Promise<void> {
    const current = deps.capturePane();
    const [sending, approvals] = await Promise.allSettled([
      deps.readInFlightMode(),
      deps.readApprovalMode(),
    ]);
    const failed = [sending, approvals].find(
      (result): result is PromiseRejectedResult => result.status === "rejected",
    );
    if (failed && current()) patch({ manageError: failed.reason });
  }

  async function setInFlightMode(mode: InFlightMode): Promise<boolean> {
    const fail = deps.beginWrite();
    try {
      // The shell arbitrates the answer: a newer streamed change wins.
      await deps.writeInFlightMode(mode);
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function setApprovalMode(mode: ApprovalMode): Promise<boolean> {
    const fail = deps.beginWrite();
    try {
      // The shell arbitrates the answer: a newer streamed change wins.
      await deps.writeApprovalMode(mode);
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function setReviewModel(model: string | null): Promise<boolean> {
    const fail = deps.beginWrite();
    try {
      // The shell arbitrates the answer: a newer change wins, and the read
      // after the write settles the effective Model beside the choice.
      await deps.writeReviewModel(model);
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  function exceptionsOf(answer: {
    approval_exceptions?: ApprovalExceptionView[] | null;
  }): ApprovalExceptionView[] {
    return answer.approval_exceptions ?? [];
  }

  // The plain-language approval exceptions belong to the signed-in User. The
  // Space answers the list after each write, so the rows show the confirmed
  // record rather than an optimistic guess.
  async function addException(effect: "ask" | "allow", text: string): Promise<boolean> {
    const fail = deps.beginWrite();
    try {
      const answer = await commands.command("approval_exception_add", { effect, text });
      patch({ approvalExceptions: exceptionsOf(answer), managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function removeException(id: string): Promise<boolean> {
    const fail = deps.beginWrite();
    try {
      const answer = await commands.command("approval_exception_remove", { id });
      patch({ approvalExceptions: exceptionsOf(answer), managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function toggleException(id: string, enabled: boolean): Promise<boolean> {
    const before = state.approvalExceptions.map((exception) => ({ ...exception }));
    const fail = deps.beginWrite();
    patch({
      approvalExceptions: before.map((exception) =>
        exception.id === id ? { ...exception, enabled } : exception,
      ),
    });
    try {
      const answer = await commands.command("approval_exception_toggle", { id, enabled });
      patch({ approvalExceptions: exceptionsOf(answer), managing: false });
      return true;
    } catch (reason) {
      patch({ approvalExceptions: before });
      fail(reason);
      return false;
    }
  }

  async function setStandingWorkPaused(value: boolean): Promise<boolean> {
    const fail = deps.beginWrite();
    try {
      // Only the changed field goes on the wire: the Space keeps every other
      // policy, so two admins editing different switches never overwrite
      // each other.
      const answer = await commands.command("space_update", {
        standing_work_paused: value,
      });
      patch({
        standingWorkPaused: answer.standing_work_paused,
        allowPersonalProviders: answer.allow_personal_providers ?? state.allowPersonalProviders,
        managing: false,
      });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function setAllowPersonalProviders(value: boolean): Promise<boolean> {
    const fail = deps.beginWrite();
    try {
      const answer = await commands.command("space_update", {
        allow_personal_providers: value,
      });
      patch({
        standingWorkPaused: answer.standing_work_paused,
        allowPersonalProviders: answer.allow_personal_providers ?? value,
        managing: false,
      });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  return {
    refreshPreferences,
    setInFlightMode,
    setApprovalMode,
    setReviewModel,
    addException,
    removeException,
    toggleException,
    setStandingWorkPaused,
    setAllowPersonalProviders,
  };
}
