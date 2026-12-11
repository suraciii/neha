import { createEffect, createSignal, For, Show } from "solid-js";
import {
  type Account,
  type AuthenticatorSetup,
  api,
  type DeploymentConfig,
  type HostAccount,
  type Session,
  type User,
} from "@/shared/api";
import { createResendCooldown } from "@/shared/authentication";
import { type BridgeResult, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import AccountAuthenticator from "./AccountAuthenticator";
import AccountPasskeys from "./AccountPasskeys";
import { roleLabel } from "./labels";
import PhoneConnectSection from "./PhoneConnectSection";
import type { createAccountSectionState, SessionsStatus } from "./state";
import TerminalLoginSection from "./TerminalLoginSection";

// Older desktop mocks expose only the Space chip. The Your Spaces methods are
// optional here so those pages keep rendering while the shell catches up.
type YourSpacesBridge = NonNullable<ReturnType<typeof spacePageBridge>> & {
  hostedRoot?: () => Promise<string | null>;
  openYourSpaces?: () => Promise<BridgeResult>;
};

function desktopYourSpaces(): YourSpacesBridge | null {
  return spacePageBridge();
}

// What a session's client kind is called in the User's words. A kind this build
// does not know reads as the Space recorded it.
function sessionKind(kind: string): string {
  if (kind === "browser") return t("settings.account.kind.browser");
  if (kind === "cli") return t("settings.account.kind.cli");
  return kind;
}

// What one session is called: the client's kind and the name it gave itself,
// which the Space leaves empty when the client gave none.
function sessionLabel(session: Session): string {
  const kind = sessionKind(session.kind);
  return session.name === "" ? kind : `${kind} (${session.name})`;
}

// When a session signed in or last used it, in the reader's language. The Space
// states microseconds since the epoch.
function sessionStamp(microseconds: number): string {
  return dateTimeLabel(new Date(Math.floor(microseconds / 1_000)).toISOString());
}

export default function AccountSection(props: {
  shown: boolean;
  hideTitle?: boolean;
  onNote: (note: Parameters<typeof t>[0] | null) => void;
  state: ReturnType<typeof createAccountSectionState>;
  account: Account;
  identity?: string | null;
  operator?: boolean;
  deployment: DeploymentConfig | null;
  yourSpacesUrl: string | null;
  accountUrl: string | null;
  users: User[];
  sessions: Session[];
  sessionsStatus: SessionsStatus;
  busy: boolean;
  error: string | null;
  onAuthenticatorStart: () => Promise<AuthenticatorSetup | null>;
  onAuthenticatorConfirm: (code: string) => Promise<boolean>;
  onAuthenticatorRemove: (code: string) => Promise<boolean>;
  onRevokeSession: (session: string) => Promise<boolean>;
  onRefreshSessions: () => Promise<void>;
  onSignOut: () => void;
  onSessionExpired: () => void;
  onEnterDeviceCode: () => void;
  // A shell request to open the Connect phone dialog when this pane is shown.
  autoOpenPhoneConnect?: boolean;
  onSignOutEverywhere: () => Promise<boolean>;
  onChangePassword: (current: string, next: string) => Promise<boolean>;
}) {
  const {
    armedSignOutEverywhere,
    setArmedSignOutEverywhere,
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
  } = props.state;
  const inline = () => props.deployment?.address_mode === "single_origin";
  const subdomain = () => props.deployment?.address_mode === "subdomain";
  const [desktopRoot, setDesktopRoot] = createSignal<string | null | undefined>(undefined);
  const [yourSpacesError, setYourSpacesError] = createSignal<string | null>(null);
  const [hostIdentity, setHostIdentity] = createSignal<
    (HostAccount & { has_authenticator: boolean; has_password?: boolean }) | null
  >(null);
  const needsCurrentPassword = () => hostIdentity()?.has_password !== false;
  const [verifyRequested, setVerifyRequested] = createSignal(false);
  const [verifyCode, setVerifyCode] = createSignal("");
  const [verifyError, setVerifyError] = createSignal<string | null>(null);
  const [verifyBusy, setVerifyBusy] = createSignal(false);
  const verifyCooldown = createResendCooldown(60);

  async function refreshHostIdentity(): Promise<void> {
    try {
      setHostIdentity(await api.hostMe());
    } catch {
      setHostIdentity(null);
    }
  }

  createEffect(
    () => props.shown && inline(),
    (visible) => {
      if (visible) void refreshHostIdentity();
    },
  );

  async function requestEmailVerification(): Promise<void> {
    if (verifyBusy()) return;
    setVerifyBusy(true);
    setVerifyError(null);
    try {
      await api.requestEmailVerification();
      setVerifyRequested(true);
      verifyCooldown.start();
    } catch {
      setVerifyError(t("host.verify.failed"));
    } finally {
      setVerifyBusy(false);
    }
  }

  async function confirmEmailVerification(): Promise<void> {
    if (verifyBusy() || verifyCode().trim() === "") return;
    setVerifyBusy(true);
    setVerifyError(null);
    try {
      await api.verifyEmail(verifyCode().trim());
      setVerifyRequested(false);
      setVerifyCode("");
      await refreshHostIdentity();
    } catch {
      setVerifyError(t("host.verify.failed"));
    } finally {
      setVerifyBusy(false);
    }
  }
  createEffect(
    () => props.deployment,
    (deployment) => {
      if (deployment?.address_mode !== "subdomain") return;
      const bridge = desktopYourSpaces();
      if (!bridge?.openYourSpaces || !bridge.hostedRoot) return;
      let active = true;
      void bridge.hostedRoot().then(
        (root) => {
          if (active) setDesktopRoot(root);
        },
        () => {
          if (active) setDesktopRoot(null);
        },
      );
      return () => {
        active = false;
      };
    },
  );
  // The Account panel: whether the way to end every session is armed by a first
  // press, and the password form the User types into. A change shows its own
  // error and its own note, because a refused password is not another panel's
  // business.
  // Ends another client's session. Signing in again brings it back, so the row
  // asks once.
  async function revokeSession(session: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onRevokeSession(session)) {
      props.onNote("settings.account.session.signOut.done");
    }
  }

  // Ending every session is not reversible from this client, so it asks twice.
  async function signOutEverywhere() {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onSignOutEverywhere()) setArmedSignOutEverywhere(false);
  }

  function signOut() {
    if (props.busy) return;
    props.onNote(null);
    props.onSignOut();
  }

  // The two ways to end this client's session. A single-origin Space keeps them
  // in the Sessions block's footer; a Hosted Space leaves them to its
  // Deployment root, where the Account's spaces and sessions live.
  const signOutControls = () => (
    <>
      <button class="btn btn--quiet" type="button" disabled={props.busy} onClick={() => signOut()}>
        {t("settings.account.signOut.client")}
      </button>
      <InlineConfirm
        armed={armedSignOutEverywhere()}
        label={t("settings.account.signOut.everywhere")}
        confirmLabel={t("settings.account.signOut.everywhere.armed")}
        hint={t("settings.account.signOut.everywhere.hint")}
        disabled={props.busy}
        onArm={() => setArmedSignOutEverywhere(true)}
        onCancel={() => setArmedSignOutEverywhere(false)}
        onConfirm={signOutEverywhere}
      />
    </>
  );

  async function openYourSpaces() {
    if (props.busy) return;
    const bridge = desktopYourSpaces();
    if (!bridge?.openYourSpaces) return;
    setYourSpacesError(null);
    try {
      const result = await bridge.openYourSpaces();
      if (result?.ok === false) {
        setYourSpacesError(result.message || t("settings.account.yourSpaces.failed"));
      }
    } catch {
      setYourSpacesError(t("settings.account.yourSpaces.failed"));
    }
  }

  // The new password is typed twice, and the two fields are compared here: a
  // mismatch is the form's own to say, not the Space's.
  async function changePassword() {
    if (props.busy) return;
    setPasswordError(null);
    setPasswordChanged(false);
    if ((needsCurrentPassword() && currentPassword() === "") || newPassword() === "") {
      setPasswordError(t("settings.account.password.empty"));
      return;
    }
    if (newPassword() !== againPassword()) {
      setPasswordError(t("settings.account.password.mismatch"));
      return;
    }
    props.onNote(null);
    if (
      await props.onChangePassword(needsCurrentPassword() ? currentPassword() : "", newPassword())
    ) {
      setCurrentPassword("");
      setNewPassword("");
      setAgainPassword("");
      setPasswordChanged(true);
      void refreshHostIdentity();
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section settings-account">
        <Show when={!props.hideTitle}>
          <h2 class="settings-section__title">{t("settings.section.account")}</h2>
        </Show>
        <p class="settings-section__meta">
          {props.account.display_name} · {props.identity || roleLabel(props.account.role)}
        </p>
        <Show when={props.operator}>
          <span class="chip chip--default">{t("settings.members.operator")}</span>
        </Show>

        <Show when={subdomain()}>
          <div class="panel__form settings-account__block">
            <h3 class="panel__subtitle">{t("settings.account.security.title")}</h3>
            <p class="panel__note">{t("settings.account.security.note")}</p>
            <Show
              when={props.accountUrl}
              fallback={
                <p class="panel__note" role="status">
                  {t("settings.account.security.unavailable")}
                </p>
              }
            >
              {(url) => (
                <div class="row__actions">
                  <a class="btn btn--quiet" href={url()} target="_blank" rel="noopener noreferrer">
                    {t("settings.account.security.open")}
                  </a>
                </div>
              )}
            </Show>
          </div>
        </Show>

        <Show when={subdomain()}>
          <div class="panel__form settings-account__block">
            <h3 class="panel__subtitle">{t("settings.account.yourSpaces.title")}</h3>
            <p class="panel__note">{t("settings.account.yourSpaces.note")}</p>
            <Show
              when={desktopYourSpaces()?.openYourSpaces}
              fallback={
                <Show
                  when={props.yourSpacesUrl}
                  fallback={
                    <p class="panel__note" role="status">
                      {t("settings.account.yourSpaces.unavailable")}
                    </p>
                  }
                >
                  <div class="row__actions">
                    <a
                      class="btn btn--quiet"
                      href={props.yourSpacesUrl ?? undefined}
                      target="_blank"
                      rel="noopener noreferrer"
                    >
                      {t("settings.account.yourSpaces.open")}
                    </a>
                  </div>
                </Show>
              }
            >
              <Show
                when={desktopRoot() !== null}
                fallback={
                  <p class="panel__note" role="status">
                    {t("settings.account.yourSpaces.unavailable")}
                  </p>
                }
              >
                <div class="row__actions">
                  <button
                    class="btn btn--quiet"
                    type="button"
                    disabled={props.busy}
                    onClick={() => void openYourSpaces()}
                  >
                    {t("settings.account.yourSpaces.open")}
                  </button>
                </div>
              </Show>
            </Show>
            <Show when={yourSpacesError()}>
              <p class="form__error" role="alert">
                {yourSpacesError()}
              </p>
            </Show>
          </div>
        </Show>

        <Show
          when={
            inline() &&
            props.deployment?.email_delivery &&
            hostIdentity()?.email &&
            !hostIdentity()?.email_verified
          }
        >
          <div class="panel__form settings-account__block">
            <h3 class="panel__subtitle">{t("host.verify.title")}</h3>
            <p class="panel__note">{hostIdentity()?.email}</p>
            <Show
              when={verifyRequested()}
              fallback={
                <>
                  <p class="panel__note">{t("host.verify.hint")}</p>
                  <button
                    class="btn btn--quiet"
                    type="button"
                    disabled={verifyBusy()}
                    onClick={() => void requestEmailVerification()}
                  >
                    {t("host.verify.send")}
                  </button>
                </>
              }
            >
              <p class="panel__note" role="status">
                {t("host.verify.code_hint")}
              </p>
              <label class="field">
                <span class="field__label">{t("host.verify.code")}</span>
                <input
                  class="input"
                  inputmode="numeric"
                  autocomplete="one-time-code"
                  pattern="[0-9]{6}"
                  maxlength={6}
                  value={verifyCode()}
                  onInput={(event) =>
                    setVerifyCode(event.currentTarget.value.replace(/\D/g, "").slice(0, 6))
                  }
                />
              </label>
              <div class="row__actions">
                <button
                  class="btn btn--primary"
                  type="button"
                  disabled={verifyBusy() || verifyCode().trim() === ""}
                  onClick={() => void confirmEmailVerification()}
                >
                  {t("host.verify.action")}
                </button>
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={verifyBusy() || verifyCooldown.active()}
                  onClick={() => void requestEmailVerification()}
                >
                  {verifyCooldown.active()
                    ? `${t("host.verify.resend")} (${verifyCooldown.remaining()}s)`
                    : t("host.verify.resend")}
                </button>
              </div>
            </Show>
            <Show when={verifyError()}>
              <p class="form__error" role="alert">
                {verifyError()}
              </p>
            </Show>
          </div>
        </Show>

        <Show when={inline()}>
          <AccountPasskeys state={props.state} onSessionExpired={props.onSessionExpired} />
        </Show>

        <Show when={inline()}>
          <AccountAuthenticator
            userId={props.account.id}
            users={props.users}
            busy={props.busy}
            error={props.error}
            onStart={props.onAuthenticatorStart}
            onConfirm={props.onAuthenticatorConfirm}
            onRemove={props.onAuthenticatorRemove}
          />
        </Show>

        <Show when={inline()}>
          <div
            class="panel__form settings-account__block"
            aria-busy={
              props.sessionsStatus === "idle" || props.sessionsStatus === "loading"
                ? "true"
                : "false"
            }
          >
            <h3 class="panel__subtitle">{t("settings.account.sessions")}</h3>
            <p class="panel__note">{t("settings.account.sessions.note")}</p>
            <Show when={props.sessionsStatus === "idle" || props.sessionsStatus === "loading"}>
              <p class="rows__empty" role="status">
                {t("settings.account.sessions.loading")}
              </p>
            </Show>
            <Show when={props.sessionsStatus === "error"}>
              <div class="settings-error-bar">
                <p class="panel__note">{t("settings.account.sessions.error")}</p>
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={props.busy}
                  onClick={() => void props.onRefreshSessions()}
                >
                  {t("settings.account.sessions.retry")}
                </button>
              </div>
            </Show>
            <Show when={props.sessionsStatus === "ready"}>
              <Show
                when={props.sessions.length > 0}
                fallback={<p class="rows__empty">{t("settings.account.sessions.empty")}</p>}
              >
                <div class="rows">
                  <For each={props.sessions}>
                    {(session) => (
                      <div class="row">
                        <span class="row__text">
                          <span class="row__name">{sessionLabel(session)}</span>
                          <span class="row__meta">
                            {t("settings.account.session.signedIn", {
                              time: sessionStamp(session.createdAt),
                            })}
                          </span>
                          <span class="row__meta">
                            {t("settings.account.session.lastSeen", {
                              time: sessionStamp(session.lastSeen),
                            })}
                          </span>
                        </span>
                        <Show
                          when={session.current}
                          fallback={
                            <button
                              class="btn btn--quiet"
                              type="button"
                              disabled={props.busy}
                              onClick={() => void revokeSession(session.id)}
                            >
                              {t("settings.account.session.signOut")}
                            </button>
                          }
                        >
                          <span class="chip chip--default">
                            {t("settings.account.session.current")}
                          </span>
                        </Show>
                      </div>
                    )}
                  </For>
                </div>
              </Show>
            </Show>
            <div class="panel__foot panel__foot--end">{signOutControls()}</div>
          </div>
          <div class="settings-account__block">
            <PhoneConnectSection
              deployment={props.deployment}
              autoOpen={props.autoOpenPhoneConnect}
            />
            <TerminalLoginSection onEnter={props.onEnterDeviceCode} />
          </div>
        </Show>

        <Show when={inline()}>
          <form
            class="panel__form settings-account__block"
            onSubmit={(event) => {
              event.preventDefault();
              void changePassword();
            }}
          >
            <h3 class="panel__subtitle">
              {needsCurrentPassword()
                ? t("settings.account.password.title")
                : t("settings.account.password.setTitle")}
            </h3>
            <p class="panel__note">
              {needsCurrentPassword()
                ? t("settings.account.password.hint")
                : t("settings.account.password.setHint")}
            </p>
            <Show when={needsCurrentPassword()}>
              <label class="field">
                <span class="field__label">{t("settings.account.password.current")}</span>
                <input
                  class="input"
                  name="current_password"
                  type="password"
                  autocomplete="current-password"
                  value={currentPassword()}
                  onInput={(event) => setCurrentPassword(event.currentTarget.value)}
                />
              </label>
            </Show>
            <div class="field-row">
              <label class="field">
                <span class="field__label">{t("settings.account.password.new")}</span>
                <input
                  class="input"
                  name="new_password"
                  type="password"
                  autocomplete="new-password"
                  value={newPassword()}
                  onInput={(event) => setNewPassword(event.currentTarget.value)}
                />
              </label>
              <label class="field">
                <span class="field__label">{t("settings.account.password.again")}</span>
                <input
                  class="input"
                  name="new_password_again"
                  type="password"
                  autocomplete="new-password"
                  value={againPassword()}
                  onInput={(event) => setAgainPassword(event.currentTarget.value)}
                />
              </label>
            </div>
            <Show when={passwordError()}>
              <p class="form__error" role="alert">
                {passwordError()}
              </p>
            </Show>
            <Show when={passwordChanged()}>
              <p class="panel__note" role="status">
                {t("settings.account.password.done")}
              </p>
            </Show>
            <div class="panel__foot panel__foot--end">
              <button class="btn btn--primary" type="submit" disabled={props.busy}>
                {props.busy
                  ? t("common.working")
                  : needsCurrentPassword()
                    ? t("settings.account.password.action")
                    : t("settings.account.password.setAction")}
                <Icon name="arrow-right" size="sm" />
              </button>
            </div>
          </form>
        </Show>
      </section>
    </Show>
  );
}
