import type { Accessor, StoreSetter } from "solid-js";
import { onCleanup, untrack } from "solid-js";
import type { Account, AuthenticatorStart, Commands, Session } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import type { SettingsState } from "../store";

export interface SessionSectionDeps {
  commands: Commands;
  patch: (values: Partial<SettingsState>) => void;
  state: SettingsState;
  setState: StoreSetter<SettingsState>;
  account: Accessor<Account | null>;
  refreshPeople: () => Promise<void>;
}

export function createSessionSection(deps: SessionSectionDeps) {
  const { commands, patch, state, setState, account, refreshPeople } = deps;

  // A section change or a retry can start another read before the first answer
  // lands. Only the newest answer may replace the list or its status.
  let sessionsRequest = 0;
  let sessionsFailure: unknown | null = null;
  onCleanup(() => {
    sessionsRequest += 1;
  });

  async function refreshSessions(): Promise<void> {
    const request = ++sessionsRequest;
    if (untrack(() => state.hosted) !== false) {
      const failed = untrack(() => state.manageError) === sessionsFailure;
      sessionsFailure = null;
      patch({
        sessions: [],
        sessionsStatus: "idle",
        ...(failed ? { manageError: null } : {}),
      });
      return;
    }
    patch({ sessionsStatus: "loading" });
    try {
      const sessions = await commands.command<Session[]>("session_list");
      if (request !== sessionsRequest) return;
      patch({
        sessions,
        sessionsStatus: "ready",
        // A successful retry clears the failure this read owns, not a newer
        // refusal another Settings command wrote.
        ...(untrack(() => state.manageError) === sessionsFailure ? { manageError: null } : {}),
      });
      sessionsFailure = null;
    } catch (reason) {
      if (request !== sessionsRequest) return;
      // A failed read keeps the list the page already shows. A refused session
      // leaves the workspace through the page's own check.
      sessionsFailure = reason;
      patch({ sessionsStatus: "error", manageError: reason });
    }
  }

  // Authenticator writes change the caller's flag in the directory. The command
  // answers first; the read that follows keeps every other row current too.
  async function startAuthenticator(): Promise<AuthenticatorStart | null> {
    patch({ managing: true, manageError: null });
    try {
      const answer = await commands.command<AuthenticatorStart>("authenticator_start");
      patch({ managing: false });
      return answer;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return null;
    }
  }

  function authenticatorRefusal(reason: unknown): unknown {
    if (reason instanceof ProtocolError && reason.code === "unauthorized") {
      return { key: "settings.account.authenticator.invalid" };
    }
    if (reason instanceof ProtocolError && reason.code === "rate_limited") {
      return { key: "settings.account.authenticator.tooMany" };
    }
    return reason;
  }

  async function confirmAuthenticator(code: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<{ enabled: boolean }>("authenticator_confirm", { code });
      setState((draft) => {
        draft.users = draft.users.map((known) =>
          known.id === account()?.id ? { ...known, authenticator: true } : known,
        );
      });
      await refreshPeople();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: authenticatorRefusal(reason), managing: false });
      return false;
    }
  }

  async function removeAuthenticator(code: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<{ enabled: boolean }>("authenticator_remove", { code });
      setState((draft) => {
        draft.users = draft.users.map((known) =>
          known.id === account()?.id ? { ...known, authenticator: false } : known,
        );
      });
      await refreshPeople();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: authenticatorRefusal(reason), managing: false });
      return false;
    }
  }

  async function resetAuthenticator(user: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<{ user: string; enabled: boolean }>("authenticator_reset", { user });
      setState((draft) => {
        draft.users = draft.users.map((known) =>
          known.id === user ? { ...known, authenticator: false } : known,
        );
      });
      await refreshPeople();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function revokeSession(session: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("session_revoke", { session });
      await refreshSessions();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function changePassword(current: string, next: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("password_change", { current, new: next });
      await refreshSessions();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  return {
    startAuthenticator,
    confirmAuthenticator,
    removeAuthenticator,
    resetAuthenticator,
    revokeSession,
    refreshSessions,
    changePassword,
  };
}
