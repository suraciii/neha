import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import {
  type Account,
  type AuthenticatorSetup,
  api,
  type DeploymentConfig,
  type HostAccount,
  isLocalDeployment,
  isLocalLoopbackOnly,
  type Session,
  type User,
} from "@/shared/api";
import { createResendCooldown } from "@/shared/authentication";
import { type BridgeResult, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import { passkeySupported } from "@/shared/lib/webauthn";
import ActionMenu from "@/shared/ui/ActionMenu";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import AccountAuthenticator from "./AccountAuthenticator";
import AccountPasskeys from "./AccountPasskeys";
import ExternalIdentities from "./ExternalIdentities";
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
  return session.name.trim() || kind;
}

// When a session signed in or last used it, in the reader's language. The Space
// states microseconds since the epoch.
function sessionStamp(microseconds: number): string {
  return dateTimeLabel(new Date(Math.floor(microseconds / 1_000)).toISOString());
}

export default function AccountSection(props: {
  shown: boolean;
  hideTitle?: boolean;
  surface?: "host-root" | "space";
  onNote: (note: Parameters<typeof t>[0] | null) => void;
  /** Reports the Account after it moves to a new email address. */
  onEmailChanged?: (account: HostAccount) => void;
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
  onRevokeOtherSessions: () => Promise<boolean>;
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
  const manageInline = () =>
    props.surface === "host-root" || props.deployment?.address_mode === "single_origin";
  const localLoopbackSpace = () =>
    props.surface !== "host-root" && isLocalLoopbackOnly(props.deployment);
  const showInlineCredentials = () => manageInline() && !localLoopbackSpace();
  const showSubdomainLinks = () =>
    props.surface !== "host-root" && props.deployment?.address_mode === "subdomain";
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
  // The Account's address can move to a new one. The request is the same
  // exchange as verification: a code to the new address, unless the deployment
  // has no mailer, in which case the address changes at once.
  const [emailChangeOpen, setEmailChangeOpen] = createSignal(false);
  const [newEmail, setNewEmail] = createSignal("");
  const [emailPassword, setEmailPassword] = createSignal("");
  const [emailTotp, setEmailTotp] = createSignal("");
  const [emailCode, setEmailCode] = createSignal("");
  const [emailCodeSent, setEmailCodeSent] = createSignal(false);
  const [emailError, setEmailError] = createSignal<string | null>(null);
  const [emailNote, setEmailNote] = createSignal<string | null>(null);
  const [emailBusy, setEmailBusy] = createSignal(false);
  const emailCooldown = createResendCooldown(60);
  // Password and passkey setup are forms, not status: they stay folded until
  // the User asks for them, and only one is open at a time.
  const [openPanel, setOpenPanel] = createSignal<"passkeys" | "password" | null>(null);
  const [otherSessionsOpen, setOtherSessionsOpen] = createSignal(false);
  const [armedOthers, setArmedOthers] = createSignal(false);
  // A Hosted Deployment names its Accounts by email, so this is where the
  // address changes. A Local Deployment has no address, and a subdomain Space
  // leaves Account security to the Deployment root.
  const canChangeEmail = () =>
    manageInline() &&
    props.deployment?.require_email === true &&
    !isLocalDeployment(props.deployment) &&
    (hostIdentity()?.email ?? "") !== "";
  const emailRequestReady = () =>
    !emailBusy() &&
    newEmail().trim() !== "" &&
    (!needsCurrentPassword() || emailPassword() !== "") &&
    (!hostIdentity()?.has_authenticator || emailTotp().length === 6);
  const emailConfirmReady = () => !emailBusy() && emailCode().length === 6;
  const emailResendReady = () => emailRequestReady() && !emailCooldown.active();

  async function refreshHostIdentity(): Promise<void> {
    try {
      setHostIdentity(await api.hostMe());
    } catch {
      setHostIdentity(null);
    }
  }

  createEffect(
    () => props.shown && manageInline(),
    (visible) => {
      if (visible) void refreshHostIdentity();
    },
  );

  // Enrolling or removing the Authenticator changes which factors the email
  // form must ask for. The page refreshing its own copy is not enough: this
  // section reads its private identity, so it re-reads that too.
  async function confirmAuthenticator(code: string): Promise<boolean> {
    const confirmed = await props.onAuthenticatorConfirm(code);
    if (confirmed) void refreshHostIdentity();
    return confirmed;
  }

  async function removeAuthenticator(code: string): Promise<boolean> {
    const removed = await props.onAuthenticatorRemove(code);
    if (removed) void refreshHostIdentity();
    return removed;
  }

  async function requestEmailVerification(): Promise<void> {
    if (verifyBusy() || verifyCooldown.active()) return;
    setVerifyBusy(true);
    setVerifyError(null);
    try {
      await api.requestEmailVerification();
      setVerifyRequested(true);
      verifyCooldown.start();
    } catch {
      setVerifyError(t("host.verify.request_failed"));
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

  // The refusal copy a failed email change carries, named the way the Account
  // page already names these failures. Only the dedicated `email_unchanged`
  // code means the current address: another refusal that lands in
  // `invalid_argument`, such as a mailer that could not deliver the code, is a
  // failed change.
  function emailChangeError(reason: unknown): string {
    const failure = reason as { status?: number; code?: string } | null;
    if (failure?.code === "invalid_email") return t("settings.account.email.invalid");
    if (failure?.code === "invalid_current_password") return t("error.currentPassword");
    if (failure?.code === "invalid_authenticator_code") {
      return t("settings.account.email.authenticator_invalid");
    }
    if (failure?.code === "email_taken") return t("settings.account.email.taken");
    if (failure?.code === "invalid_email_code") return t("host.verify.failed");
    if (failure?.code === "email_unchanged") return t("settings.account.email.same");
    if (failure?.status === 503) return t("settings.account.email.unavailable");
    if (failure?.status === 429) return t("error.rate");
    return t("settings.account.email.failed");
  }

  function openEmailChange() {
    setEmailError(null);
    setEmailNote(null);
    setEmailChangeOpen(true);
  }

  function cancelEmailChange() {
    setEmailChangeOpen(false);
    setEmailCodeSent(false);
    setNewEmail("");
    setEmailPassword("");
    setEmailTotp("");
    setEmailCode("");
    setEmailError(null);
    emailCooldown.reset();
  }

  // The request body carries only the credentials this Account has: the current
  // password when one exists, and the Authenticator code when it is on.
  function emailChangeBody(): { email: string; password?: string; totp?: string } {
    const body: { email: string; password?: string; totp?: string } = {
      email: newEmail().trim(),
    };
    if (needsCurrentPassword()) body.password = emailPassword();
    if (hostIdentity()?.has_authenticator) body.totp = emailTotp();
    return body;
  }

  // A changed address replaces the identity this section shows and then the
  // page re-reads it, so every other surface sees the new address too. The
  // confirm endpoint may answer only that ending the other Sessions is still in
  // flight; the re-read is what the caller reports either way.
  async function settleEmailChange(account: HostAccount | null): Promise<void> {
    if (account) {
      setHostIdentity((current) =>
        current
          ? { ...current, ...account }
          : { ...account, has_authenticator: false, has_password: false },
      );
    }
    setEmailChangeOpen(false);
    setEmailCodeSent(false);
    setNewEmail("");
    setEmailPassword("");
    setEmailTotp("");
    setEmailCode("");
    setEmailError(null);
    emailCooldown.reset();
    setEmailNote(t("settings.account.email.done"));
    await refreshHostIdentity();
    const updated = hostIdentity();
    if (updated) props.onEmailChanged?.(updated);
    // The change ends the Account's other Sessions, so the Sessions list this
    // section shows is stale from here on.
    void props.onRefreshSessions();
  }

  async function requestEmailChange(): Promise<void> {
    if (emailBusy()) return;
    setEmailError(null);
    setEmailNote(null);
    const email = newEmail().trim();
    if (email === "") {
      setEmailError(t("settings.account.email.invalid"));
      return;
    }
    if (email.toLowerCase() === (hostIdentity()?.email ?? "").toLowerCase()) {
      setEmailError(t("settings.account.email.same"));
      return;
    }
    setEmailBusy(true);
    try {
      const answer = await api.requestEmailChange(emailChangeBody());
      if (answer.sent) {
        setEmailCodeSent(true);
        setEmailCode("");
        // The Authenticator step that authorized this send is now spent; clear
        // it so a resend asks for a fresh code instead of re-sending a used one.
        setEmailTotp("");
        emailCooldown.start();
      } else if (answer.account) {
        await settleEmailChange(answer.account);
      }
    } catch (reason) {
      setEmailError(emailChangeError(reason));
    } finally {
      setEmailBusy(false);
    }
  }

  // Asking again keeps the address and password; an Account with an
  // Authenticator supplies a fresh six-digit code because the first one was
  // spent on the initial send.
  async function resendEmailCode(): Promise<void> {
    if (!emailResendReady()) return;
    setEmailError(null);
    setEmailBusy(true);
    try {
      const answer = await api.requestEmailChange(emailChangeBody());
      if (answer.sent) {
        setEmailTotp("");
        emailCooldown.start();
      } else if (answer.account) {
        await settleEmailChange(answer.account);
      }
    } catch (reason) {
      setEmailError(emailChangeError(reason));
    } finally {
      setEmailBusy(false);
    }
  }

  async function confirmEmailChange(): Promise<void> {
    if (!emailConfirmReady()) return;
    setEmailError(null);
    setEmailBusy(true);
    try {
      const changed = await api.confirmEmailChange({
        email: newEmail().trim(),
        code: emailCode(),
      });
      await settleEmailChange("notification" in changed ? null : changed);
    } catch (reason) {
      setEmailError(emailChangeError(reason));
    } finally {
      setEmailBusy(false);
    }
  }
  createEffect(
    () => showSubdomainLinks(),
    (linksShown) => {
      if (!linksShown) return;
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
  // Use the ID shown on this row, never its position after a refresh.
  async function revokeSession(session: string) {
    if (props.busy || !otherSessions().some((known) => known.id === session)) return;
    props.onNote(null);
    if (await props.onRevokeSession(session)) {
      props.onNote("settings.account.session.signOut.done");
    }
  }

  async function revokeOthers() {
    if (props.busy || !canRevokeOthers()) return;
    props.onNote(null);
    if (await props.onRevokeOtherSessions()) {
      setArmedOthers(false);
      setOtherSessionsOpen(false);
      props.onNote("settings.account.signOut.others.done");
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

  // The security notices this Account can act on. Each group of the section
  // appears only when it has something to say or do.
  const showingVerifyEmail = () =>
    manageInline() &&
    props.deployment?.email_delivery === true &&
    (hostIdentity()?.email ?? "") !== "" &&
    hostIdentity()?.email_verified !== true;
  const hasSignInGroup = () => showInlineCredentials() || canChangeEmail() || showingVerifyEmail();
  const passkeysOpen = () => openPanel() === "passkeys";
  const passwordOpen = () => openPanel() === "password";

  function togglePanel(panel: "passkeys" | "password") {
    setOpenPanel(openPanel() === panel ? null : panel);
  }

  const currentSession = () => props.sessions.find((session) => session.current);
  const otherSessions = createMemo(() =>
    props.sessions.filter((session) => !session.current).sort((a, b) => b.lastSeen - a.lastSeen),
  );
  const canRevokeOthers = () =>
    props.shown &&
    props.sessionsStatus === "ready" &&
    currentSession() !== undefined &&
    otherSessions().length > 1;
  createEffect(canRevokeOthers, (available) => {
    if (!available) setArmedOthers(false);
  });
  // Number identical clients in sign-in order, not by recent activity. A
  // client may supply any name, including one that looks like a numbered row.
  const sessionNames = createMemo(() => {
    const clients = props.sessions.map((session) => {
      const name = sessionLabel(session);
      return { session, name, key: name.normalize("NFKC").replace(/\s+/gu, " ").toLowerCase() };
    });
    const counts = new Map<string, number>();
    for (const { key } of clients) counts.set(key, (counts.get(key) ?? 0) + 1);
    const used = new Set(clients.map(({ key }) => key));
    const names = new Map<string, string>();
    const order = new Map<string, number>();
    for (const { session, name, key } of clients) {
      if (session.current || counts.get(key) === 1) {
        names.set(session.id, name);
        continue;
      }
      let number = (order.get(key) ?? 0) + 1;
      while (used.has(`${key} ${number}`)) number++;
      order.set(key, number);
      used.add(`${key} ${number}`);
      names.set(session.id, `${name} ${number}`);
    }
    return names;
  });

  // One Session line: the client, when it signed in and was last seen. Only a
  // Session other than this one can be ended here; this one goes with Sign out.
  function sessionRow(session: Session) {
    const name = () => sessionNames().get(session.id) ?? sessionLabel(session);
    const signedIn = () =>
      t("settings.account.session.signedIn", { time: sessionStamp(session.createdAt) });
    return (
      <div class="row settings-account__session">
        <Icon name={session.kind === "cli" ? "terminal" : "monitor"} size="sm" />
        <span class="row__text">
          <span class="row__name">{name()}</span>
          <span class="row__meta">
            {session.name.trim() ? `${sessionKind(session.kind)} · ` : ""}
            {session.current
              ? signedIn()
              : t("settings.account.session.lastSeen", { time: sessionStamp(session.lastSeen) })}
          </span>
        </span>
        <Show
          when={session.current}
          fallback={
            <ActionMenu
              label={t("settings.account.session.actions", { name: name() })}
              header={<span>{signedIn()}</span>}
              disabled={props.busy}
              items={[
                {
                  label: t("settings.account.session.signOut"),
                  ariaLabel: t("settings.account.session.end", { name: name() }),
                  danger: true,
                  onSelect: () => void revokeSession(session.id),
                },
              ]}
            />
          }
        >
          <span class="row__meta">{t("settings.account.session.current")}</span>
        </Show>
      </div>
    );
  }

  // The two ways to end this client's session. A single-origin Space keeps them
  // in the Sessions block's footer; a Hosted Space leaves them to its
  // Deployment root, where the Account's spaces and sessions live.
  const signOutControls = () => (
    <>
      <Button disabled={props.busy} onClick={signOut}>
        {t("settings.account.signOut.client")}
      </Button>
      <InlineConfirm
        armed={armedSignOutEverywhere()}
        label={t("settings.account.signOut.everywhere")}
        confirmLabel={t("settings.account.signOut.everywhere.armed")}
        hint={t("settings.account.signOut.everywhere.hint")}
        disabled={props.busy}
        onArm={() => {
          setArmedOthers(false);
          setArmedSignOutEverywhere(true);
        }}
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
        <Show when={props.operator && !isLocalDeployment(props.deployment)}>
          <span class="chip chip--default">{t("settings.members.operator")}</span>
        </Show>

        <Show when={showSubdomainLinks()}>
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

        <Show when={showSubdomainLinks()}>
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

        <Show when={hasSignInGroup()}>
          <section class="settings-account__group" aria-labelledby="settings-account-signin">
            <h3 id="settings-account-signin" class="settings-account__group-title">
              {t("settings.account.group.signin")}
            </h3>

            <Show when={showingVerifyEmail()}>
              <div class="panel__form">
                <h4 class="panel__subtitle">{t("host.verify.title")}</h4>
                <p class="panel__note">{hostIdentity()?.email}</p>
                <Show
                  when={verifyRequested()}
                  fallback={
                    <>
                      <p class="panel__note">
                        {props.deployment?.initial_credit_enabled
                          ? t("host.verify.hint_credit")
                          : t("host.verify.hint")}
                      </p>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        disabled={verifyBusy() || verifyCooldown.active()}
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
                      class="btn btn--quiet"
                      type="button"
                      disabled={verifyBusy() || verifyCooldown.active()}
                      onClick={() => void requestEmailVerification()}
                    >
                      {verifyCooldown.active()
                        ? `${t("host.verify.resend")} (${verifyCooldown.remaining()}s)`
                        : t("host.verify.resend")}
                    </button>
                    <button
                      class="btn btn--primary"
                      type="button"
                      disabled={verifyBusy() || verifyCode().trim() === ""}
                      onClick={() => void confirmEmailVerification()}
                    >
                      {t("host.verify.action")}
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

            <Show when={canChangeEmail()}>
              <form
                class="panel__form"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (emailCodeSent()) void confirmEmailChange();
                  else void requestEmailChange();
                }}
              >
                <h4 class="panel__subtitle">{t("settings.account.email.title")}</h4>
                <p class="panel__note">{t("settings.account.email.hint")}</p>
                <p class="panel__note">{hostIdentity()?.email}</p>
                <Show when={emailNote()}>
                  <p class="panel__note" role="status">
                    {emailNote()}
                  </p>
                </Show>
                <Show when={!emailChangeOpen()}>
                  <div class="panel__foot panel__foot--end">
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={emailBusy()}
                      onClick={openEmailChange}
                    >
                      {t("settings.account.email.action")}
                    </button>
                  </div>
                </Show>
                <Show when={emailChangeOpen()}>
                  <label class="field">
                    <span class="field__label">{t("settings.account.email.new")}</span>
                    <input
                      class="input"
                      name="new_email"
                      type="email"
                      autocomplete="email"
                      value={newEmail()}
                      onInput={(event) => {
                        setNewEmail(event.currentTarget.value);
                        setEmailError(null);
                        // The code was sent to the address the User just left
                        // behind, so an edited address starts the request again.
                        if (emailCodeSent()) {
                          setEmailCodeSent(false);
                          setEmailCode("");
                        }
                        emailCooldown.reset();
                      }}
                    />
                  </label>
                  <Show when={needsCurrentPassword()}>
                    <label class="field">
                      <span class="field__label">{t("settings.account.password.current")}</span>
                      <input
                        class="input"
                        name="email_password"
                        type="password"
                        autocomplete="current-password"
                        value={emailPassword()}
                        onInput={(event) => setEmailPassword(event.currentTarget.value)}
                      />
                    </label>
                  </Show>
                  <Show when={hostIdentity()?.has_authenticator}>
                    <label class="field">
                      <span class="field__label">{t("settings.account.email.authenticator")}</span>
                      <input
                        class="input"
                        name="email_totp"
                        inputmode="numeric"
                        autocomplete="one-time-code"
                        pattern="[0-9]{6}"
                        maxlength={6}
                        value={emailTotp()}
                        onInput={(event) =>
                          setEmailTotp(event.currentTarget.value.replace(/\D/g, "").slice(0, 6))
                        }
                      />
                      <Show when={emailCodeSent() && emailTotp().length !== 6}>
                        <span class="field__hint">
                          {t("settings.account.email.authenticator_resend_hint")}
                        </span>
                      </Show>
                    </label>
                  </Show>
                  <Show when={emailError()}>
                    <p class="form__error" role="alert">
                      {emailError()}
                    </p>
                  </Show>
                  <Show when={emailCodeSent()}>
                    <p class="panel__note" role="status">
                      {t("settings.account.email.code_hint")}
                    </p>
                    <label class="field">
                      <span class="field__label">{t("settings.account.email.code")}</span>
                      <input
                        class="input"
                        name="email_code"
                        inputmode="numeric"
                        autocomplete="one-time-code"
                        pattern="[0-9]{6}"
                        maxlength={6}
                        value={emailCode()}
                        onInput={(event) =>
                          setEmailCode(event.currentTarget.value.replace(/\D/g, "").slice(0, 6))
                        }
                      />
                    </label>
                    <div class="panel__foot panel__foot--end">
                      <button
                        class="btn btn--quiet"
                        type="button"
                        disabled={emailBusy()}
                        onClick={cancelEmailChange}
                      >
                        {t("common.cancel")}
                      </button>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        disabled={!emailResendReady()}
                        onClick={() => void resendEmailCode()}
                      >
                        {emailCooldown.active()
                          ? `${t("settings.account.email.send")} (${emailCooldown.remaining()}s)`
                          : t("settings.account.email.send")}
                      </button>
                      <button
                        class="btn btn--primary"
                        type="submit"
                        disabled={!emailConfirmReady()}
                      >
                        {emailBusy() ? t("common.working") : t("settings.account.email.confirm")}
                      </button>
                    </div>
                  </Show>
                  <Show when={!emailCodeSent()}>
                    <div class="panel__foot panel__foot--end">
                      <button
                        class="btn btn--quiet"
                        type="button"
                        disabled={emailBusy()}
                        onClick={cancelEmailChange}
                      >
                        {t("common.cancel")}
                      </button>
                      <button
                        class="btn btn--primary"
                        type="submit"
                        disabled={!emailRequestReady()}
                      >
                        {emailBusy()
                          ? t("common.working")
                          : props.deployment?.email_delivery
                            ? t("settings.account.email.send")
                            : t("settings.account.email.action")}
                      </button>
                    </div>
                  </Show>
                </Show>
              </form>
            </Show>

            <Show when={showInlineCredentials()}>
              <div class="settings-account__factors">
                <div class="settings-account__factor">
                  <div class="row">
                    <span class="row__text">
                      <span class="row__name">{t("settings.account.passkeys")}</span>
                      <Show when={!passkeySupported()}>
                        <span class="row__meta">{t("settings.account.passkeys.unsupported")}</span>
                      </Show>
                    </span>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      aria-expanded={passkeysOpen() ? "true" : "false"}
                      aria-controls="settings-account-passkeys"
                      disabled={props.busy}
                      onClick={() => togglePanel("passkeys")}
                    >
                      <Icon name={passkeysOpen() ? "chevron-up" : "chevron-down"} size="sm" />
                      {t("settings.account.passkeys.manage")}
                    </button>
                  </div>
                  <Show when={passkeysOpen()}>
                    <div id="settings-account-passkeys" class="settings-account__factor-body">
                      <AccountPasskeys
                        state={props.state}
                        onSessionExpired={props.onSessionExpired}
                      />
                    </div>
                  </Show>
                </div>

                <div class="settings-account__factor">
                  <AccountAuthenticator
                    userId={props.account.id}
                    users={props.users}
                    busy={props.busy}
                    error={props.error}
                    onStart={props.onAuthenticatorStart}
                    onConfirm={confirmAuthenticator}
                    onRemove={removeAuthenticator}
                  />
                </div>

                {/* A Deployment that turned password sign-in off has no password
                    to change here; it admits people another way. */}
                <Show when={props.deployment?.password_login !== false}>
                  <div class="settings-account__factor">
                    <div class="row">
                      <span class="row__text">
                        <span class="row__name">{t("settings.account.password.label")}</span>
                      </span>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        aria-expanded={passwordOpen() ? "true" : "false"}
                        aria-controls="settings-account-password"
                        disabled={props.busy}
                        onClick={() => togglePanel("password")}
                      >
                        <Icon name={passwordOpen() ? "chevron-up" : "chevron-down"} size="sm" />
                        {needsCurrentPassword()
                          ? t("settings.account.password.action")
                          : t("settings.account.password.setAction")}
                      </button>
                    </div>
                    <Show when={passwordOpen()}>
                      <form
                        id="settings-account-password"
                        class="settings-account__factor-body panel__form"
                        onSubmit={(event) => {
                          event.preventDefault();
                          void changePassword();
                        }}
                      >
                        <p class="panel__note">
                          {needsCurrentPassword()
                            ? t("settings.account.password.hint")
                            : t("settings.account.password.setHint")}
                        </p>
                        <Show when={needsCurrentPassword()}>
                          <label class="field">
                            <span class="field__label">
                              {t("settings.account.password.current")}
                            </span>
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
                            {props.busy ? t("common.working") : t("common.save")}
                            <Icon name="arrow-right" size="sm" />
                          </button>
                        </div>
                      </form>
                    </Show>
                  </div>
                </Show>
              </div>
            </Show>

            {/* External sign-in is managed on the entry that owns this Account.
                A Deployment that stopped configuring providers still lists links
                that outlived them, so the User can clean them up. */}
            <Show when={showInlineCredentials()}>
              <ExternalIdentities
                providers={props.deployment?.external_providers ?? []}
                passwordLogin={props.deployment?.password_login !== false}
                passkeyEnabled={props.deployment?.passkey_enabled === true}
              />
            </Show>
          </section>
        </Show>

        <Show when={manageInline()}>
          <section class="settings-account__group" aria-labelledby="settings-account-sessions">
            <div class="settings-account__sessions-head">
              <h3 id="settings-account-sessions" class="settings-account__group-title">
                {t("settings.account.sessions")}
              </h3>
              <Show when={canRevokeOthers()}>
                <InlineConfirm
                  armed={armedOthers()}
                  label={t("settings.account.signOut.others")}
                  actionClass="btn btn--ghost btn--sm"
                  confirmLabel={t("settings.account.signOut.others.confirm")}
                  hint={t("settings.account.signOut.others.hint")}
                  disabled={props.busy}
                  onArm={() => {
                    setArmedSignOutEverywhere(false);
                    setArmedOthers(true);
                  }}
                  onCancel={() => setArmedOthers(false)}
                  onConfirm={revokeOthers}
                />
              </Show>
            </div>
            <div
              class="panel__form"
              aria-busy={
                props.sessionsStatus === "idle" || props.sessionsStatus === "loading"
                  ? "true"
                  : "false"
              }
            >
              <Show when={props.sessionsStatus === "idle" || props.sessionsStatus === "loading"}>
                <p class="rows__empty" role="status">
                  {t("settings.account.sessions.loading")}
                </p>
              </Show>
              <Show when={props.sessionsStatus === "error"}>
                <div class="settings-error-bar">
                  <p class="panel__note">{t("settings.account.sessions.error")}</p>
                  <Button disabled={props.busy} onClick={() => void props.onRefreshSessions()}>
                    {t("settings.account.sessions.retry")}
                  </Button>
                </div>
              </Show>
              <Show when={props.sessionsStatus === "ready"}>
                <Show
                  when={props.sessions.length > 0}
                  fallback={<p class="rows__empty">{t("settings.account.sessions.empty")}</p>}
                >
                  <div class="rows" id="settings-account-sessions-list">
                    <For each={props.sessions.filter((session) => session.current)}>
                      {sessionRow}
                    </For>
                    <For
                      each={
                        otherSessionsOpen() || !currentSession()
                          ? otherSessions()
                          : otherSessions().slice(0, 3)
                      }
                    >
                      {sessionRow}
                    </For>
                  </div>
                  <Show when={currentSession() && otherSessions().length > 3}>
                    <Button
                      variant="ghost"
                      ariaExpanded={otherSessionsOpen()}
                      ariaControls="settings-account-sessions-list"
                      onClick={() => setOtherSessionsOpen(!otherSessionsOpen())}
                    >
                      {otherSessionsOpen()
                        ? t("settings.account.sessions.less")
                        : t("settings.account.sessions.more", {
                            count: otherSessions().length - 3,
                          })}
                      <Icon name={otherSessionsOpen() ? "chevron-up" : "chevron-down"} size="sm" />
                    </Button>
                  </Show>
                </Show>
              </Show>
              <div class="panel__foot panel__foot--end">{signOutControls()}</div>
            </div>
          </section>

          <section class="settings-account__group" aria-labelledby="settings-account-devices">
            <h3 id="settings-account-devices" class="settings-account__group-title">
              {t("settings.account.group.devices")}
            </h3>
            <PhoneConnectSection
              deployment={props.deployment}
              autoOpen={props.autoOpenPhoneConnect}
            />
            <TerminalLoginSection onEnter={props.onEnterDeviceCode} />
          </section>
        </Show>
      </section>
    </Show>
  );
}
