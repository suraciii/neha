import { createSignal, onSettled, Show } from "solid-js";
import { AccountSection, type SessionsStatus } from "@/shared/account";
import {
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
import PageHeader from "@/shared/ui/PageHeader";

export default function HostAccountPage(props: {
  account: HostAccount;
  config: DeploymentConfig;
  onSignedOut: () => void;
  /** Reports the Account after it moves to a new email address. */
  onEmailChanged?: (account: HostAccount) => void;
}) {
  const [sessions, setSessions] = createSignal<Session[]>([]);
  const [sessionsStatus, setSessionsStatus] = createSignal<SessionsStatus>("idle");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<unknown | null>(null);
  const [identity, setIdentity] = createSignal<HostMe>({
    ...props.account,
    has_authenticator: false,
    has_password: false,
  });
  const [identityStatus, setIdentityStatus] = createSignal<"loading" | "ready" | "error">(
    "loading",
  );
  const [users, setUsers] = createSignal([
    {
      id: identity().id,
      display_name: identity().display_name,
      role: (identity().is_operator ? "owner" : "member") as SpaceAccount["role"],
      authenticator: identity().has_authenticator,
    },
  ]);
  const account = (): SpaceAccount => ({
    id: identity().id,
    display_name: identity().display_name,
    is_admin: identity().is_operator,
    role: identity().is_operator ? "owner" : "member",
  });
  const [armedSignOutEverywhere, setArmedSignOutEverywhere] = createSignal(false);
  const [armedPasskeyRemove, setArmedPasskeyRemove] = createSignal<string | null>(null);
  const [currentPassword, setCurrentPassword] = createSignal("");
  const [newPassword, setNewPassword] = createSignal("");
  const [againPassword, setAgainPassword] = createSignal("");
  const [passwordError, setPasswordError] = createSignal<string | null>(null);
  const [passwordChanged, setPasswordChanged] = createSignal(false);
  const state = {
    armedSignOutEverywhere,
    setArmedSignOutEverywhere,
    armedPasskeyRemove,
    setArmedPasskeyRemove,
    currentPassword,
    setCurrentPassword,
    newPassword,
    setNewPassword,
    againPassword,
    setAgainPassword,
    passwordError,
    setPasswordError,
    passwordChanged,
    setPasswordChanged,
  };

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
      setIdentity(value);
      setUsers((rows) => rows.map((row) => ({ ...row, authenticator: value.has_authenticator })));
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

  async function signOutEverywhere(): Promise<boolean> {
    return write(async () => {
      await api.logout(true);
    }, props.onSignedOut);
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
    void write(async () => {
      await api.logout(false);
    }, props.onSignedOut);
  }

  onSettled(() => {
    void refreshSessions();
    void refreshIdentity().catch(setError);
  });

  return (
    <section class="host__card host__account">
      <PageHeader
        variant="inline"
        measure="full"
        class="host__account-head"
        title={t("settings.section.account")}
        actions={
          <a class="btn btn--quiet" href="/">
            {t("host.admin.back")}
          </a>
        }
      />
      <Show when={identityStatus() === "loading"}>
        <p class="host__muted" role="status">
          {t("settings.account.identity.loading")}
        </p>
      </Show>
      <AccountSection
        shown
        hideTitle
        surface="host-root"
        state={state}
        account={account()}
        identity={identity().email ?? identity().username}
        operator={identity().is_operator}
        deployment={props.config}
        yourSpacesUrl={null}
        accountUrl={null}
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
          window.history.pushState(null, "", "/device");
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
      />
      <Show when={error()}>
        {(reason) => (
          <p class="form__error" role="alert">
            {messageFor(reason())}
          </p>
        )}
      </Show>
    </section>
  );
}
