import { createSignal, onCleanup, onSettled, Show } from "solid-js";
import { AccountSection, createAccountSectionState, type SessionsStatus } from "@/shared/account";
import type {
  AuthenticatorSetup,
  DeploymentConfig,
  HostAccount,
  HostMe,
  Session,
  Account as SpaceAccount,
} from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import Banner from "@/shared/ui/Banner";
import PageHeader from "@/shared/ui/PageHeader";
import { LoadingState } from "@/shared/ui/Spinner";
import { pushConsoleHistory } from "../model/consoleRoute";

export default function HostAccountPage(props: {
  account: HostAccount;
  config: DeploymentConfig;
  onSignedOut: () => void;
  /** Reports the Account after it moves to a new email address. */
  onEmailChanged?: (account: HostAccount) => void;
  /** Runs after the Account verifies its email address. */
  onEmailVerified?: () => void | Promise<void>;
  /** Pending direct Space invitations waiting in the Console inbox. */
  pendingInvitationsCount?: number;
  /** Moves to the Console Invitations section without a page load. */
  onOpenInvitations?: () => void;
}) {
  const [sessions, setSessions] = createSignal<Session[]>([]);
  const [sessionsStatus, setSessionsStatus] = createSignal<SessionsStatus>("idle");
  const [sessionError, setSessionError] = createSignal<unknown | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<unknown | null>(null);
  const [fetchedIdentity, setFetchedIdentity] = createSignal<HostMe | null>(null);
  const identity = (): HostMe =>
    fetchedIdentity() ?? {
      ...props.account,
      has_authenticator: false,
      has_password: false,
      has_passkey: false,
    };
  const [identityStatus, setIdentityStatus] = createSignal<"loading" | "ready" | "error">(
    "loading",
  );
  const users = () => [
    {
      id: identity().id,
      display_name: identity().display_name,
      role: (identity().is_operator ? "owner" : "member") as SpaceAccount["role"],
      authenticator: identity().has_authenticator,
    },
  ];
  const account = (): SpaceAccount => ({
    id: identity().id,
    display_name: identity().display_name,
    is_admin: identity().is_operator,
    role: identity().is_operator ? "owner" : "member",
  });
  const state = createAccountSectionState();

  // A section change or a retry can start another read before the first answer
  // lands. Only the newest answer may replace the list or its status.
  let sessionsRequest = 0;
  let sessionsFailure: unknown | null = null;
  onCleanup(() => {
    sessionsRequest += 1;
  });
  async function refreshSessions() {
    const request = ++sessionsRequest;
    // The Session action error that predates this read is stale once a newer
    // list lands; an error written while the read was in flight is not.
    const staleSessionError = sessionError();
    setSessionsStatus("loading");
    try {
      const list = await api.sessions();
      if (request !== sessionsRequest) return;
      setSessions(list);
      setSessionsStatus("ready");
      // A successful retry clears the failure this read owns, not a newer
      // refusal another Account command wrote.
      setError((current) => (current === sessionsFailure ? null : current));
      sessionsFailure = null;
      setSessionError((current) => (current === staleSessionError ? null : current));
    } catch (reason) {
      if (request !== sessionsRequest) return;
      sessionsFailure = reason;
      failPage(reason);
      setSessionsStatus("error");
    }
  }

  // A page-level failure (another Account action, an identity read, or the
  // Sessions read) makes an earlier Session action error stale.
  function failPage(reason: unknown): void {
    setError(reason);
    setSessionError(null);
  }

  async function refreshIdentity(): Promise<void> {
    setIdentityStatus("loading");
    try {
      const value = await api.hostMe();
      setFetchedIdentity(value);
      setIdentityStatus("ready");
    } catch (reason) {
      setIdentityStatus("error");
      throw reason;
    }
  }

  async function write(action: () => Promise<unknown>, after?: () => void): Promise<boolean> {
    setBusy(true);
    setError(null);
    setSessionError(null);
    try {
      await action();
      after?.();
      return true;
    } catch (reason) {
      failPage(reason);
      return false;
    } finally {
      setBusy(false);
    }
  }

  // A refused Session write belongs beside the Sessions list, not in the
  // page-level error banner below the Account section.
  async function writeSession(action: () => Promise<unknown>): Promise<boolean> {
    setBusy(true);
    setSessionError(null);
    try {
      await action();
      void refreshSessions();
      return true;
    } catch (reason) {
      setSessionError(reason);
      return false;
    } finally {
      setBusy(false);
    }
  }

  // A Session that is already gone is signed out: end the Console session
  // locally instead of leaving the reader on an Account page that cannot act.
  async function endSession(all: boolean): Promise<void> {
    try {
      await api.logout(all);
    } catch (reason) {
      if (!(reason instanceof ApiError) || reason.status !== 401) throw reason;
    }
  }

  async function signOutEverywhere(): Promise<boolean> {
    return write(() => endSession(true), props.onSignedOut);
  }

  async function startAuthenticator(): Promise<AuthenticatorSetup | null> {
    setBusy(true);
    setError(null);
    setSessionError(null);
    try {
      return await api.authenticatorStart();
    } catch (reason) {
      failPage(reason);
      return null;
    } finally {
      setBusy(false);
    }
  }

  function signOut() {
    void write(() => endSession(false), props.onSignedOut);
  }

  onSettled(() => {
    void refreshSessions();
    void refreshIdentity().catch(failPage);
  });

  const sessionErrorMessage = () => {
    const reason = sessionError();
    return reason === null ? null : messageFor(reason);
  };

  return (
    <section class="host__section host__account">
      <PageHeader
        variant="inline"
        measure="full"
        class="host__account-head"
        title={t("console.nav.account")}
      />
      <Show when={identityStatus() === "loading"}>
        <LoadingState label={t("settings.account.identity.loading")} />
      </Show>
      <AccountSection
        shown
        hideTitle
        surface="console"
        state={state}
        account={account()}
        identity={identity().email ?? identity().username}
        operator={identity().is_operator}
        deployment={props.config}
        users={users()}
        sessions={sessions()}
        sessionsStatus={sessionsStatus()}
        busy={busy()}
        error={error() ? messageFor(error()) : null}
        sessionError={sessionErrorMessage()}
        onAuthenticatorStart={startAuthenticator}
        onAuthenticatorConfirm={(code) =>
          write(async () => {
            await api.authenticatorConfirm(code);
            await refreshIdentity();
          })
        }
        onAuthenticatorRemove={(code) =>
          write(async () => {
            await api.authenticatorRemove(code);
            await refreshIdentity();
          })
        }
        onRevokeSession={(id) => writeSession(() => api.revokeSession(id))}
        onRevokeOtherSessions={() => writeSession(api.revokeOtherSessions)}
        onRefreshSessions={refreshSessions}
        onSignOut={signOut}
        onSessionExpired={props.onSignedOut}
        onEnterDeviceCode={() => {
          pushConsoleHistory("/device");
          window.dispatchEvent(new PopStateEvent("popstate"));
        }}
        onSignOutEverywhere={signOutEverywhere}
        onChangePassword={(current, next) =>
          write(
            () => api.changePassword(current, next),
            () => {
              void refreshSessions();
              void refreshIdentity().catch(() => {});
            },
          )
        }
        onNote={() => {}}
        onEmailChanged={(account) => {
          void refreshIdentity();
          props.onEmailChanged?.(account);
        }}
        onEmailVerified={props.onEmailVerified}
        pendingInvitationsCount={props.pendingInvitationsCount}
        onOpenInvitations={props.onOpenInvitations}
      />
      <Show when={error()}>{(reason) => <Banner tone="error">{messageFor(reason())}</Banner>}</Show>
    </section>
  );
}
