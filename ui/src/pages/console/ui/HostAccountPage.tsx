import { createSignal, onSettled, Show } from "solid-js";
import { AccountSection, createAccountSectionState, type SessionsStatus } from "@/shared/account";
import {
  ApiError,
  type AuthenticatorSetup,
  api,
  type DeploymentConfig,
  type HostAccount,
  type HostMe,
  type Session,
  type Account as SpaceAccount,
} from "@/shared/api";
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
}) {
  const [sessions, setSessions] = createSignal<Session[]>([]);
  const [sessionsStatus, setSessionsStatus] = createSignal<SessionsStatus>("idle");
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

  async function refreshSessions() {
    setSessionsStatus("loading");
    try {
      setSessions(await api.sessions());
      setSessionsStatus("ready");
    } catch (reason) {
      setError(reason);
      setSessionsStatus("error");
    }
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
    try {
      await action();
      after?.();
      return true;
    } catch (reason) {
      setError(reason);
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
    try {
      return await api.authenticatorStart();
    } catch (reason) {
      setError(reason);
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
    void refreshIdentity().catch(setError);
  });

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
        onRevokeSession={(id) =>
          write(
            () => api.revokeSession(id),
            () => void refreshSessions(),
          )
        }
        onRevokeOtherSessions={() => write(api.revokeOtherSessions, () => void refreshSessions())}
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
      />
      <Show when={error()}>{(reason) => <Banner tone="error">{messageFor(reason())}</Banner>}</Show>
    </section>
  );
}
