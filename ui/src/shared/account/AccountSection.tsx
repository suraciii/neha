import { api } from "@/shared/http";
import "./account.css";
import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import {
  type Account,
  type AuthenticatorSetup,
  type DeploymentConfig,
  type HostAccount,
  type HostMe,
  isLocalDeployment,
  isLocalLoopbackOnly,
  type Session,
  type User,
} from "@/shared/api/wire";
import { createResendCooldown } from "@/shared/authentication";
import { saveSpaceExportAsInDesktop, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { passkeySupported } from "@/shared/lib/browser";
import { dateTimeLabel } from "@/shared/lib/format";
import { openShortcutLayer } from "@/shared/lib/interaction";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PasswordInput from "@/shared/ui/PasswordInput";
import { LoadingState } from "@/shared/ui/Spinner";
import AccountAuthenticator from "./AccountAuthenticator";
import AccountPasskeys from "./AccountPasskeys";
import ExternalIdentities, { createExternalIdentitiesController } from "./ExternalIdentities";
import { roleLabel } from "./labels";
import PhoneConnectSection from "./PhoneConnectSection";
import type { createAccountSectionState, SessionsStatus } from "./state";
import { lockedOutIfSignedOut as lockedOutRule } from "./state";
import TerminalLoginSection from "./TerminalLoginSection";

// What a session's client kind is called in the User's words. A kind this build
// does not know reads as the Space recorded it.
function sessionKind(kind: string): string {
  if (kind === "browser") return t("settings.account.kind.browser");
  if (kind === "cli") return t("settings.account.kind.cli");
  if (kind === "desktop") return t("settings.account.kind.desktop");
  return kind;
}

// What one session is called: the client's kind and the name it gave itself,
// which the Space leaves empty when the client gave none.
function sessionLabel(session: Session): string {
  const kind = sessionKind(session.kind);
  return session.name.trim() || kind;
}

// What numbers duplicate Sessions by: a client's own name does not change
// with the interface language, and an unnamed client is its kind rather than
// the word the current language calls that kind.
function sessionIdentity(session: Session): string {
  const name = session.name.trim();
  return name !== "" ? `name:${sessionNameKey(name)}` : `kind:${sessionNameKey(session.kind)}`;
}

// The same client name in any spacing, width, or case names the same row.
function sessionNameKey(name: string): string {
  return name.normalize("NFKC").replace(/\s+/gu, " ").toLowerCase();
}

// When a session signed in or last used it, in the reader's language. The Space
// states microseconds since the epoch.
function sessionStamp(microseconds: number): string {
  return dateTimeLabel(new Date(Math.floor(microseconds / 1_000)).toISOString());
}

// What the Space has confirmed about the credential factors that make signing
// out this client safe. Unknown is kept distinct from a confirmed absence so
// the self-lockout note never tells a User who already has a password to set
// one.
function signOutFactorState(identity: HostMe | null): "present" | "absent" | "unknown" {
  if (identity === null) return "unknown";
  if (identity.has_password === true || identity.has_passkey === true) return "present";
  if (identity.has_password === false && identity.has_passkey === false) return "absent";
  return "unknown";
}

type RevokeFocus = {
  generation: number;
  restoreIds: string[];
  owned: boolean;
  parked: HTMLElement | null;
  settled: boolean;
  revoked: boolean;
};

// The Settings dialog's head protocol, matched structurally by SettingsDialog:
// a pane subview names its own title and the Back that leaves it.
export interface AccountSectionHead {
  title: string;
  backLabel: string;
  onBack: () => void;
  /** One phone page above the Settings sections. */
  subpageDepth?: 1 | 2;
}

export default function AccountSection(props: {
  shown: boolean;
  hideTitle?: boolean;
  // Which entry owns this Account: the Hosted Console page or a Local Space's
  // Settings dialog. Both manage the credential inline.
  surface?: "console" | "local-space";
  // A personal Local Space leads with its devices and folds its credential
  // factors under "Password & sign-in".
  soloLocal?: boolean;
  // The Host identity the shell already read. Omitted in the Console and
  // standalone tests, where this section reads it itself.
  hostIdentity?: HostMe | null;
  // Reports a fresh identity after a credential change, so the shell's
  // account menu lockout state follows immediately.
  onHostIdentityChange?: (identity: HostMe | null) => void;
  // Whether signing out this client would lock the User out of a personal
  // Local Space. The shell owns the condition; omitted callers derive it.
  lockedOutIfSignedOut?: boolean;
  onNote: (note: Parameters<typeof t>[0] | null) => void;
  /** Reports the Account after it moves to a new email address. */
  onEmailChanged?: (account: HostAccount) => void;
  /** Runs after the Account's email address is verified. */
  onEmailVerified?: () => void | Promise<void>;
  /** Pending direct Space invitations waiting in the Console inbox. */
  pendingInvitationsCount?: number;
  /** Moves to the Console Invitations section without a page load. */
  onOpenInvitations?: () => void;
  state: ReturnType<typeof createAccountSectionState>;
  account: Account;
  identity?: string | null;
  operator?: boolean;
  deployment: DeploymentConfig | null;
  users: User[];
  sessions: Session[];
  sessionsStatus: SessionsStatus;
  busy: boolean;
  error: string | null;
  // A failed Session action, shown beside the Sessions list instead of the
  // page-level error. The owner of the action tracks what wrote it.
  sessionError?: string | null;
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
  // Opens Settings → Channels instead of pairing the Neha phone app.
  onOpenChannels?: () => void;
  // Settings owns one modal: the phone pairing becomes a pane subview there,
  // replacing the Account body and declaring its title and Back.
  onHead?: (head: AccountSectionHead | null) => void;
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
  // Both entries manage the Account's credentials inline: a Local Deployment's
  // Settings dialog and a Hosted Deployment's Console page are each the single
  // place it lives. Only a loopback-only Local Space hides the public-facing
  // credentials, which nothing off this machine could use anyway.
  const localLoopbackSpace = () =>
    (props.surface ?? "local-space") === "local-space" && isLocalLoopbackOnly(props.deployment);
  const showInlineCredentials = () => !localLoopbackSpace();
  const soloLocal = () => props.soloLocal === true;
  // A Space subdomain shares its Account with the Deployment root. The root
  // Console can end every Session itself; the Space can only send the reader
  // there, so it must not present that navigation as a completed sign-out.
  const signOutEverywhereRedirects = () =>
    props.surface !== "console" && props.deployment?.address_mode === "subdomain";
  createEffect(signOutEverywhereRedirects, (redirects) => {
    if (redirects) setArmedSignOutEverywhere(false);
  });
  // In Settings the phone pairing is a pane subview: it replaces the Account
  // body, declares the head's title and Back, and owns one Escape step. The
  // Console page and the standalone section keep the modal dialog.
  const [phoneOpen, setPhoneOpen] = createSignal(false);
  let accountRoot: HTMLElement | undefined;
  const inlinePhone = () => props.onHead !== undefined;
  // Both are memoized so a deployment refresh that repeats the same answer
  // does not re-run the auto-open, head, and shortcut-layer effects.
  // A web address or self-hosted direct access each complete a pairing, so
  // either keeps the subview; only a Space with neither has nothing to open.
  const phoneConnectAvailable = createMemo(
    () => props.deployment?.connect_enabled === true || props.deployment?.direct_access === true,
  );
  const phonePaneOpen = createMemo(
    () => inlinePhone() && props.shown && phoneOpen() && phoneConnectAvailable(),
  );
  function closePhone() {
    setPhoneOpen(false);
    queueMicrotask(() => {
      accountRoot?.querySelector<HTMLElement>("[data-phone-connect-open]")?.focus();
    });
  }
  // The shell's "Connect phone…" request opens the subview when the Account
  // pane shows; the standalone modal keeps its own autoOpen. The request is
  // consumed once, so closing the subview manually survives a deployment
  // refresh, while a new request resets the one-shot.
  let autoOpenPhoneHandled = false;
  createEffect(
    () => {
      const wanted = props.autoOpenPhoneConnect === true;
      const ready = wanted && props.shown && inlinePhone() && phoneConnectAvailable();
      return { wanted, ready };
    },
    ({ wanted, ready }) => {
      if (!wanted) {
        autoOpenPhoneHandled = false;
        return;
      }
      if (autoOpenPhoneHandled) return;
      if (!ready) return;
      autoOpenPhoneHandled = true;
      setPhoneOpen(true);
    },
  );
  // Leaving the Account pane, or losing the Connect phone entry, forgets the
  // subview, so the next visit starts at the Account list.
  createEffect(
    () => props.shown && phoneConnectAvailable(),
    (ready) => {
      if (!ready) setPhoneOpen(false);
    },
  );
  createEffect(
    () => ({
      head: props.onHead,
      open: phonePaneOpen(),
      title: t("settings.account.phone.title"),
      backLabel: t("settings.account.phone.close"),
    }),
    ({ head, open, title, backLabel }) => {
      if (head === undefined) return;
      if (!open) {
        head(null);
        return;
      }
      head({ title, backLabel, onBack: closePhone, subpageDepth: 1 });
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );
  createEffect(
    () => phonePaneOpen(),
    (open) => {
      if (!open) return;
      return openShortcutLayer({ id: "phone-connect", close: closePhone });
    },
  );
  // The export runs in the desktop shell against this page's own session. A
  // browser and an older shell have no bridge method, so the action stays
  // hidden there and on Hosted deployments.
  const [exportBusy, setExportBusy] = createSignal(false);
  const [exportStatus, setExportStatus] = createSignal<string | null>(null);
  const [exportError, setExportError] = createSignal<string | null>(null);
  const canExportLocalData = () =>
    isLocalDeployment(props.deployment) &&
    typeof spacePageBridge()?.saveSpaceExportAs === "function";
  async function exportLocalData(): Promise<void> {
    if (exportBusy()) return;
    setExportBusy(true);
    setExportStatus(null);
    setExportError(null);
    try {
      const answer = await saveSpaceExportAsInDesktop();
      if (answer.canceled) return;
      if (!answer.ok) {
        setExportError(t("settings.account.exportData.failed"));
        return;
      }
      setExportStatus(
        answer.path
          ? t("settings.account.exportData.donePath", { path: answer.path })
          : t("settings.account.exportData.done"),
      );
    } finally {
      setExportBusy(false);
    }
  }
  const [localHostIdentity, setLocalHostIdentity] = createSignal<HostMe | null>(null);
  const hostIdentity = () =>
    props.hostIdentity !== undefined ? props.hostIdentity : localHostIdentity();
  let hostIdentityRefresh = 0;
  function applyHostIdentity(next: HostMe | null): void {
    // A newer credential state supersedes every section read still in flight.
    hostIdentityRefresh += 1;
    if (props.hostIdentity !== undefined) props.onHostIdentityChange?.(next);
    else setLocalHostIdentity(next);
  }
  // The shell's identity is the one authority when it hands one in; otherwise
  // this section reads its own on first show. Either way the lockout rule reads
  // the same identity fields.
  const lockedOut = () =>
    props.lockedOutIfSignedOut ??
    lockedOutRule({
      soloLocal: soloLocal(),
      isDesktopClient: spacePageBridge() !== null,
      hasPassword: hostIdentity()?.has_password,
      hasPasskey: hostIdentity()?.has_passkey,
    });
  const needsCurrentPassword = () => hostIdentity()?.has_password !== false;
  // A confirmed factor restores the sign-out controls even when the shell's
  // coarse locked-out flag has not caught up; an unconfirmed identity stays
  // fail-closed but gets its own copy instead of claiming no factor exists.
  const lockedOutNotice = () => {
    if (!lockedOut()) return null;
    const factors = signOutFactorState(hostIdentity());
    if (factors === "present") return null;
    return factors === "absent"
      ? t("settings.account.signOut.lockedOut")
      : t("settings.account.signOut.lockedOutUnknown");
  };
  const [verifyRequested, setVerifyRequested] = createSignal(false);
  const [verifyCode, setVerifyCode] = createSignal("");
  const [verifyError, setVerifyError] = createSignal<string | null>(null);
  const [emailVerifiedLocally, setEmailVerifiedLocally] = createSignal(false);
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
  // What the last successful Session action said, beside the Sessions list.
  // A newer action replaces it; a list refresh does not.
  const [sessionsNote, setSessionsNote] = createSignal<string | null>(null);
  // A newer Session error replaces the success; a list reload does not.
  createEffect(
    () => (props.sessionError ?? null) !== null || props.sessionsStatus === "error",
    (failed) => {
      if (failed) setSessionsNote(null);
    },
  );
  // A Session row leaves the list while its sign-out refreshes the list, so
  // the keyboard is parked in the stable Sessions group and then handed to the
  // next remaining client, or to the group itself when nothing is left.
  let revokeFocusGeneration = 0;
  let pendingRevokeFocus: RevokeFocus | null = null;
  let cancelRevokeFocusFrame: (() => void) | null = null;
  // A Hosted Account that carries an email address may change it here, even
  // when `require_email` is off. A Local Deployment has no email-change flow.
  const canChangeEmail = () =>
    !isLocalDeployment(props.deployment) && (hostIdentity()?.email ?? "") !== "";
  const emailRequestReady = () =>
    !emailBusy() &&
    newEmail().trim() !== "" &&
    (!needsCurrentPassword() || emailPassword() !== "") &&
    (!hostIdentity()?.has_authenticator || emailTotp().length === 6);
  const emailConfirmReady = () => !emailBusy() && emailCode().length === 6;
  const emailResendReady = () => emailRequestReady() && !emailCooldown.active();

  async function refreshHostIdentity(): Promise<void> {
    const request = ++hostIdentityRefresh;
    try {
      const identity = await api.hostMe();
      // A slower response from before a newer credential change must not
      // restore the old passkey/password facts.
      if (request !== hostIdentityRefresh) return;
      applyHostIdentity(identity);
    } catch {
      // A transient refresh failure keeps the identity already known: clearing
      // it would re-arm the fail-closed lockout and hide controls that worked
      // a moment ago. Only the shell's sign-out clears the identity.
    }
  }

  createEffect(
    () => props.shown && props.hostIdentity === undefined && localHostIdentity() === null,
    (ownsRead) => {
      if (ownsRead) void refreshHostIdentity();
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
      setVerifyError(t("console.verify.request_failed"));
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
      setEmailVerifiedLocally(true);
      externalIdentities.clearVerifiedProvider();
      setVerifyRequested(false);
      setVerifyCode("");
      await refreshHostIdentity();
      // The verification itself succeeded; a follow-up page refresh that fails
      // must not turn it into a failed verification.
      try {
        await props.onEmailVerified?.();
      } catch {
        // The verified identity above is still the section's answer.
      }
    } catch {
      setVerifyError(t("console.verify.failed"));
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
    if (failure?.code === "invalid_email_code") return t("console.verify.failed");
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
  function emailChangeBody(): { email: string; password?: string; authenticator?: string } {
    const body: { email: string; password?: string; authenticator?: string } = {
      email: newEmail().trim(),
    };
    if (needsCurrentPassword()) body.password = emailPassword();
    if (hostIdentity()?.has_authenticator) body.authenticator = emailTotp();
    return body;
  }

  // A changed address replaces the identity this section shows and then the
  // page re-reads it, so every other surface sees the new address too. The
  // confirm endpoint may answer only that ending the other Sessions is still in
  // flight; the re-read is what the caller reports either way.
  async function settleEmailChange(account: HostAccount | null): Promise<void> {
    setEmailVerifiedLocally(false);
    externalIdentities.clearVerifiedProvider();
    if (account) {
      const current = hostIdentity();
      applyHostIdentity(
        current
          ? { ...current, ...account }
          : { ...account, has_authenticator: false, has_password: false, has_passkey: false },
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
  // Use the ID shown on this row, never its position after a refresh.
  const sessionsStatusNow = () => props.sessionsStatus;
  async function revokeSession(session: string) {
    const target = otherSessions().find((known) => known.id === session);
    if (props.busy || props.sessionsStatus !== "ready" || !target) return;
    const name = sessionNames().get(session) ?? sessionLabel(target);
    props.onNote(null);
    setSessionsNote(null);
    const pending = beginRevokeFocus(session);
    let revoked = false;
    try {
      revoked = await props.onRevokeSession(session);
    } catch (reason) {
      settleRevokeFocus(pending, false);
      throw reason;
    }
    if (revoked) {
      setSessionsNote(
        sessionsStatusNow() === "error"
          ? null
          : t("settings.account.session.signOut.done", { name }),
      );
    }
    settleRevokeFocus(pending, revoked);
  }

  function sessionsSection(): HTMLElement | undefined {
    return (
      accountRoot?.querySelector<HTMLElement>(
        'section[aria-labelledby="settings-account-sessions"]',
      ) ?? undefined
    );
  }

  function sessionsHeading(): HTMLElement | undefined {
    return accountRoot?.querySelector<HTMLElement>("#settings-account-sessions") ?? undefined;
  }

  function otherSessionsHeading(): HTMLElement | undefined {
    return (
      accountRoot?.querySelector<HTMLElement>("#settings-account-other-sessions") ??
      sessionsHeading()
    );
  }

  function sessionsRetry(): HTMLButtonElement | undefined {
    return (
      sessionsSection()?.querySelector<HTMLButtonElement>(".banner--error button") ?? undefined
    );
  }

  function sessionRowElement(session: string): HTMLElement | undefined {
    return Array.from(accountRoot?.querySelectorAll<HTMLElement>("[data-session-id]") ?? []).find(
      (row) => row.dataset.sessionId === session,
    );
  }

  function sessionActionTrigger(session: string): HTMLButtonElement | undefined {
    const trigger = sessionRowElement(session)?.querySelector<HTMLButtonElement>("button");
    return trigger && !trigger.disabled ? trigger : undefined;
  }

  function cancelRevokeFocus(): void {
    revokeFocusGeneration += 1;
    pendingRevokeFocus = null;
    cancelRevokeFocusFrame?.();
    cancelRevokeFocusFrame = null;
  }

  function scheduleAfterRender(run: () => void): void {
    if (typeof requestAnimationFrame === "function") {
      const frame = requestAnimationFrame(() => {
        cancelRevokeFocusFrame = null;
        run();
      });
      cancelRevokeFocusFrame = () => {
        if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(frame);
      };
    } else {
      const timer = setTimeout(() => {
        cancelRevokeFocusFrame = null;
        run();
      }, 0);
      cancelRevokeFocusFrame = () => clearTimeout(timer);
    }
  }

  function focusStillParked(pending: RevokeFocus): boolean {
    const active = document.activeElement;
    if (pending.parked?.isConnected && active === pending.parked) return true;
    return active === null || active === document.body;
  }

  function beginRevokeFocus(session: string): RevokeFocus | null {
    const active = document.activeElement;
    const row = sessionRowElement(session);
    const owned =
      active === null ||
      active === document.body ||
      (row !== undefined && active !== null && row.contains(active));
    if (!owned) {
      cancelRevokeFocus();
      return null;
    }
    const ordered = otherSessions().map((known) => known.id);
    const index = ordered.indexOf(session);
    const restoreIds = Array.from(
      new Set(
        [ordered[index + 1], ordered[index - 1]].filter((id): id is string => id !== undefined),
      ),
    );
    cancelRevokeFocus();
    const park = sessionsHeading();
    const pending: RevokeFocus = {
      generation: revokeFocusGeneration,
      restoreIds,
      owned: true,
      parked: park ?? null,
      settled: false,
      revoked: false,
    };
    pendingRevokeFocus = pending;
    park?.focus({ preventScroll: true });
    return pending;
  }

  function focusAfterRevoke(pending: RevokeFocus): HTMLElement | undefined {
    for (const id of pending.restoreIds) {
      const trigger = sessionActionTrigger(id);
      if (trigger) return trigger;
    }
    const first = otherSessions()[0]?.id;
    if (first) {
      const trigger = sessionActionTrigger(first);
      if (trigger) return trigger;
    }
    return otherSessionsHeading() ?? sessionsHeading();
  }

  function focusAfterSessionError(): HTMLElement | undefined {
    const retry = sessionsRetry();
    if (retry && !retry.disabled && retry.isConnected) return retry;
    return sessionsHeading() ?? otherSessionsHeading();
  }

  function scheduleRevokeOutcome(pending: RevokeFocus, pick: () => HTMLElement | undefined): void {
    if (pendingRevokeFocus?.generation !== pending.generation) return;
    pendingRevokeFocus = null;
    cancelRevokeFocusFrame?.();
    cancelRevokeFocusFrame = null;
    if (!pending.owned) return;
    const generation = pending.generation;
    scheduleAfterRender(() => {
      if (generation !== revokeFocusGeneration) return;
      if (!focusStillParked(pending)) return;
      pick()?.focus({ preventScroll: true });
    });
  }

  function settleRevokeFocus(pending: RevokeFocus | null, revoked: boolean): void {
    if (!pending || pendingRevokeFocus?.generation !== pending.generation) return;
    pending.settled = true;
    pending.revoked = revoked;
    if (!revoked) {
      scheduleRevokeOutcome(pending, focusAfterSessionError);
      return;
    }
    if (props.sessionsStatus === "error") {
      if (!props.busy) scheduleRevokeOutcome(pending, focusAfterSessionError);
      return;
    }
    if (props.sessionsStatus === "ready") {
      scheduleRevokeOutcome(pending, () => focusAfterRevoke(pending));
    }
  }

  createEffect(
    () => ({ status: props.sessionsStatus, busy: props.busy }),
    ({ status, busy }) => {
      const pending = pendingRevokeFocus;
      if (!pending?.settled) return;
      if (status === "error") {
        if (busy) return;
        scheduleRevokeOutcome(pending, focusAfterSessionError);
      } else if (status === "ready" && pending.revoked) {
        scheduleRevokeOutcome(pending, () => focusAfterRevoke(pending));
      }
    },
  );

  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) cancelRevokeFocus();
    },
  );
  onCleanup(() => cancelRevokeFocus());

  async function revokeOthers() {
    if (props.busy || !canRevokeOthers()) return;
    const count = otherSessions().length;
    props.onNote(null);
    setSessionsNote(null);
    if (await props.onRevokeOtherSessions()) {
      setArmedOthers(false);
      setOtherSessionsOpen(false);
      setSessionsNote(t("settings.account.signOut.others.done", { count }));
    }
  }

  // Ending every session is not reversible from this client, so it asks twice.
  async function signOutEverywhere() {
    if (props.busy) return;
    props.onNote(null);
    setSessionsNote(null);
    if (await props.onSignOutEverywhere()) setArmedSignOutEverywhere(false);
  }

  function signOut() {
    if (props.busy) return;
    props.onNote(null);
    props.onSignOut();
  }

  // The security notices this Account can act on. Each group of the section
  // appears only when it has something to say or do.
  const externalProviders = () => props.deployment?.external_providers ?? [];
  const externalIdentities = createExternalIdentitiesController({
    providers: externalProviders,
    passwordLogin: () => props.deployment?.password_login !== false,
    passkeyEnabled: () => props.deployment?.passkey_enabled === true,
    onEmailVerified: async () => {
      setEmailVerifiedLocally(true);
      const current = hostIdentity();
      if (current && !current.email_verified) {
        applyHostIdentity({ ...current, email_verified: true });
      }
      await refreshHostIdentity();
      try {
        await props.onEmailVerified?.();
      } catch {
        // The verified identity above is still the section's answer.
      }
    },
  });
  const isEmailVerified = () => hostIdentity()?.email_verified === true || emailVerifiedLocally();
  const showingVerifyEmail = () =>
    props.deployment?.email_delivery === true &&
    (hostIdentity()?.email ?? "") !== "" &&
    !isEmailVerified();
  const showingExternalVerifyEmail = () =>
    props.deployment?.email_delivery !== true &&
    showInlineCredentials() &&
    (hostIdentity()?.email ?? "") !== "" &&
    !isEmailVerified() &&
    externalProviders().length > 0;
  const externalVerifyCandidates = () =>
    externalIdentities.loadStatus() === "ready"
      ? externalIdentities.unlinkedProviders()
      : externalProviders();
  const externalVerifyAllLinked = () =>
    externalIdentities.loadStatus() === "ready" &&
    externalIdentities.unlinkedProviders().length === 0;
  const externalVerifyHasMatchingLinkedEmail = () => {
    const target = hostIdentity()?.email?.trim().toLowerCase() ?? "";
    if (target === "") return false;
    const configuredIds = new Set(externalProviders().map((provider) => provider.id));
    return (externalIdentities.identities() ?? []).some(
      (linked) =>
        configuredIds.has(linked.provider_id) &&
        (linked.email ?? "").trim().toLowerCase() === target,
    );
  };
  const hasSignInGroup = () =>
    showInlineCredentials() ||
    canChangeEmail() ||
    showingVerifyEmail() ||
    showingExternalVerifyEmail();
  const passkeysOpen = () => openPanel() === "passkeys";
  const passwordOpen = () => openPanel() === "password";

  function togglePanel(panel: "passkeys" | "password") {
    setOpenPanel(openPanel() === panel ? null : panel);
  }

  const currentSession = () => props.sessions.find((session) => session.current);
  const otherSessions = createMemo(() =>
    props.sessions.filter((session) => !session.current).sort((a, b) => b.lastSeen - a.lastSeen),
  );
  // Only a list with a known current session folds the rest behind the first
  // three rows: without it every row is one of the candidates, so all stay in
  // view instead of guessing which client is reading.
  const visibleOtherSessions = () =>
    otherSessionsOpen() || !currentSession() ? otherSessions() : otherSessions().slice(0, 3);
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
  // A Session that has appeared keeps its label while this section is mounted:
  // ending a duplicate must not renumber the others or let them take its
  // number, and a new Session gets the next label that collides with nothing.
  // A fresh mount lays the list out again from the sessions then present.
  // The assignment keeps the stable identity and number, not the displayed
  // word, so changing language renames an unnamed client without renumbering.
  const sessionAssignments = new Map<string, { identity: string; number: number | null }>();
  const sessionNumbers = new Map<string, number>();
  const sessionNames = createMemo(() => {
    const clients = props.sessions.map((session) => {
      const name = sessionLabel(session);
      return {
        session,
        name,
        key: sessionNameKey(name),
        identity: sessionIdentity(session),
      };
    });
    const counts = new Map<string, number>();
    for (const { key } of clients) counts.set(key, (counts.get(key) ?? 0) + 1);
    // The current Session shows its plain name, and a client may name itself
    // like a numbered row: both kinds of label are taken before numbering.
    const currentKeys = new Set(
      clients.filter(({ session }) => session.current).map(({ key }) => key),
    );
    const literalKeys = new Set(clients.map(({ key }) => key));
    const occupied = new Set(currentKeys);
    const kept = new Map<string, number | null>();
    for (const { session, name, identity } of clients) {
      if (session.current) continue;
      const known = sessionAssignments.get(session.id);
      if (!known || known.identity !== identity) continue;
      const label = known.number === null ? name : `${name} ${known.number}`;
      const labelKey = sessionNameKey(label);
      if (occupied.has(labelKey)) continue;
      if (known.number !== null && literalKeys.has(labelKey)) continue;
      kept.set(session.id, known.number);
      occupied.add(labelKey);
    }
    const names = new Map<string, string>();
    for (const { session, name, key, identity } of clients) {
      const keptLabel = kept.get(session.id);
      let number: number | null = null;
      let label: string;
      if (session.current) {
        label = name;
      } else if (keptLabel !== undefined) {
        number = keptLabel;
        label = number === null ? name : `${name} ${number}`;
      } else if ((counts.get(key) ?? 0) > 1 || occupied.has(key) || currentKeys.has(key)) {
        let next = sessionNumbers.get(identity) ?? 0;
        let candidate = "";
        let candidateKey = "";
        do {
          next += 1;
          candidate = `${name} ${next}`;
          candidateKey = sessionNameKey(candidate);
        } while (
          literalKeys.has(candidateKey) ||
          occupied.has(candidateKey) ||
          currentKeys.has(candidateKey)
        );
        sessionNumbers.set(identity, next);
        number = next;
        label = candidate;
      } else {
        label = name;
      }
      sessionAssignments.set(session.id, { identity, number });
      occupied.add(sessionNameKey(label));
      names.set(session.id, label);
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
      <div class="row settings-account__session" data-session-id={session.id}>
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
        <Show when={!session.current}>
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
        </Show>
      </div>
    );
  }

  // The two ways to end this client's session, in the Sessions block's footer.
  const signOutControls = () => (
    <>
      <Button variant="ghost" disabled={props.busy} onClick={signOut}>
        {t("settings.account.signOut.client")}
      </Button>
      <Show
        when={signOutEverywhereRedirects()}
        fallback={
          <InlineConfirm
            armed={armedSignOutEverywhere()}
            label={t("settings.account.signOut.everywhere")}
            confirmLabel={t("settings.account.signOut.everywhere.armed")}
            actionVariant="ghost-danger"
            hint={t("settings.account.signOut.everywhere.hint")}
            disabled={props.busy}
            onArm={() => {
              setArmedOthers(false);
              setArmedSignOutEverywhere(true);
            }}
            onCancel={() => setArmedSignOutEverywhere(false)}
            onConfirm={signOutEverywhere}
          />
        }
      >
        <div class="settings-account__signout-account">
          <Button variant="ghost" disabled={props.busy} onClick={() => void signOutEverywhere()}>
            {t("settings.account.signOut.everywhere.account")}
          </Button>
          <p class="panel__note">{t("settings.account.signOut.everywhere.account.hint")}</p>
        </div>
      </Show>
    </>
  );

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

  // The ways a new device joins this computer: the phone QR and the terminal
  // device code. A personal Local Space shows them first.
  const devicesGroup = () => (
    <section class="settings-account__group" aria-labelledby="settings-account-devices">
      <h3 id="settings-account-devices" class="settings-account__group-title">
        {t("settings.account.group.devices")}
      </h3>
      <PhoneConnectSection
        deployment={props.deployment}
        autoOpen={inlinePhone() ? undefined : props.autoOpenPhoneConnect}
        inline={inlinePhone()}
        open={inlinePhone() ? false : undefined}
        onOpenChange={
          inlinePhone()
            ? (open) => {
                if (open) setPhoneOpen(true);
              }
            : undefined
        }
        onOpenChannels={props.onOpenChannels}
      />
      <TerminalLoginSection onEnter={props.onEnterDeviceCode} />
      <Show when={canExportLocalData()}>
        <div class="row">
          <span class="row__text">
            <span class="row__name">{t("settings.account.exportData.label")}</span>
            <span class="row__meta">{t("settings.account.exportData.hint")}</span>
          </span>
          <Button variant="quiet" disabled={exportBusy()} onClick={() => void exportLocalData()}>
            {exportBusy() ? t("common.working") : t("settings.account.exportData.action")}
          </Button>
        </div>
        <Show when={exportStatus()}>
          <p class="panel__note" role="status">
            {exportStatus()}
          </p>
        </Show>
        <Show when={exportError()}>
          <Banner tone="error">{exportError()}</Banner>
        </Show>
      </Show>
    </section>
  );

  // The Account's credential factors stay together: inline in a Hosted or shared
  // Space's Sign-in group, and inside the quiet fold under a personal Local
  // Space's device connections.
  const credentialFactors = () => (
    <>
      <Show when={showInlineCredentials() || soloLocal()}>
        <div class="settings-account__factors">
          <div class="settings-account__factor">
            <div class="row">
              <span class="row__text">
                <span class="row__name">{t("settings.account.passkeys")}</span>
                <Show when={!passkeySupported()}>
                  <span class="row__meta">{t("settings.account.passkeys.unsupported")}</span>
                </Show>
              </span>
              <Button
                variant="quiet"
                icon={passkeysOpen() ? "chevron-up" : "chevron-down"}
                ariaExpanded={passkeysOpen()}
                ariaControls="settings-account-passkeys"
                disabled={props.busy}
                onClick={() => togglePanel("passkeys")}
              >
                {t("settings.account.passkeys.manage")}
              </Button>
            </div>
            <Show when={passkeysOpen()}>
              <div id="settings-account-passkeys" class="settings-account__factor-body">
                <AccountPasskeys
                  state={props.state}
                  onSessionExpired={props.onSessionExpired}
                  onChanged={(hasPasskeys) => {
                    const next = hasPasskeys === true;
                    const current = hostIdentity();
                    if (current && current.has_passkey === next) return;
                    // Apply the credential change before the re-read: if that
                    // read fails, removing the last passkey must not leave the
                    // known identity saying a passkey still exists. An unknown
                    // remaining set fails closed (no confirmed passkey).
                    if (current) {
                      applyHostIdentity({ ...current, has_passkey: next });
                    }
                    void refreshHostIdentity();
                  }}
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
                <Button
                  variant="quiet"
                  icon={passwordOpen() ? "chevron-up" : "chevron-down"}
                  ariaExpanded={passwordOpen()}
                  ariaControls="settings-account-password"
                  disabled={props.busy}
                  onClick={() => togglePanel("password")}
                >
                  {needsCurrentPassword()
                    ? t("settings.account.password.action")
                    : t("settings.account.password.setAction")}
                </Button>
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
                      : t(
                          soloLocal()
                            ? "settings.account.password.setHintLocal"
                            : "settings.account.password.setHint",
                        )}
                  </p>
                  <Show when={needsCurrentPassword()}>
                    <Field label={t("settings.account.password.current")}>
                      <PasswordInput
                        name="current_password"
                        autocomplete="current-password"
                        value={currentPassword()}
                        onInput={(event) => setCurrentPassword(event.currentTarget.value)}
                        showLabel={t("common.showSecret")}
                        hideLabel={t("common.hideSecret")}
                      />
                    </Field>
                  </Show>
                  <div class="field-row">
                    <Field label={t("settings.account.password.new")}>
                      <PasswordInput
                        name="new_password"
                        autocomplete="new-password"
                        value={newPassword()}
                        onInput={(event) => setNewPassword(event.currentTarget.value)}
                        showLabel={t("common.showSecret")}
                        hideLabel={t("common.hideSecret")}
                      />
                    </Field>
                    <Field label={t("settings.account.password.again")}>
                      <PasswordInput
                        name="new_password_again"
                        autocomplete="new-password"
                        value={againPassword()}
                        onInput={(event) => setAgainPassword(event.currentTarget.value)}
                        showLabel={t("common.showSecret")}
                        hideLabel={t("common.hideSecret")}
                      />
                    </Field>
                  </div>
                  <Show when={passwordError()}>
                    <Banner tone="error">{passwordError()}</Banner>
                  </Show>
                  <Show when={passwordChanged()}>
                    <p class="panel__note" role="status">
                      {t("settings.account.password.done")}
                    </p>
                  </Show>
                  <div class="panel__foot panel__foot--end">
                    <Button variant="primary" type="submit" disabled={props.busy}>
                      {props.busy ? t("common.working") : t("common.save")}
                    </Button>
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
      <Show when={showInlineCredentials() || soloLocal()}>
        <ExternalIdentities
          providers={externalProviders()}
          passwordLogin={props.deployment?.password_login !== false}
          passkeyEnabled={props.deployment?.passkey_enabled === true}
          controller={externalIdentities}
          hideLinkErrors={showingExternalVerifyEmail()}
        />
      </Show>
    </>
  );

  return (
    <Show when={props.shown}>
      <Show
        when={phonePaneOpen()}
        fallback={
          <section
            ref={(element) => {
              accountRoot = element;
            }}
            class="settings-section settings-account"
          >
            <Show when={!props.hideTitle}>
              <h2 class="settings-section__title">
                {soloLocal() ? t("settings.accountDevices") : t("settings.section.account")}
              </h2>
            </Show>
            <p class="settings-section__meta">
              {soloLocal()
                ? props.account.display_name
                : `${props.account.display_name} · ${props.identity || roleLabel(props.account.role)}`}
            </p>
            <Show when={props.operator && !isLocalDeployment(props.deployment)}>
              <Badge tone="subtle">{t("settings.members.operator")}</Badge>
            </Show>

            <Show when={soloLocal()}>{devicesGroup()}</Show>

            <Show when={!soloLocal() && hasSignInGroup()}>
              <section class="settings-account__group" aria-labelledby="settings-account-signin">
                <h3 id="settings-account-signin" class="settings-account__group-title">
                  {t("settings.account.group.signin")}
                </h3>

                <Show when={externalIdentities.verifiedProvider()}>
                  {(provider) => (
                    <Banner
                      tone="success"
                      role="status"
                      action={
                        <Show
                          when={(props.pendingInvitationsCount ?? 0) > 0 && props.onOpenInvitations}
                        >
                          <Button variant="quiet" onClick={() => props.onOpenInvitations?.()}>
                            {t("console.verify.viewInvitations")}
                          </Button>
                        </Show>
                      }
                    >
                      {t("console.verify.external.done", { provider: provider() })}
                    </Banner>
                  )}
                </Show>

                <Show when={showingVerifyEmail()}>
                  <div class="panel__form">
                    <h4 class="panel__subtitle">{t("console.verify.title")}</h4>
                    <p class="panel__note">{hostIdentity()?.email}</p>
                    <Show
                      when={verifyRequested()}
                      fallback={
                        <>
                          <p class="panel__note">
                            {props.deployment?.initial_credit_enabled
                              ? t("console.verify.hint_credit")
                              : t("console.verify.hint")}
                          </p>
                          <Button
                            variant="quiet"
                            disabled={verifyBusy() || verifyCooldown.active()}
                            onClick={() => void requestEmailVerification()}
                          >
                            {t("console.verify.send")}
                          </Button>
                        </>
                      }
                    >
                      <p class="panel__note" role="status">
                        {t("console.verify.code_hint")}
                      </p>
                      <Field label={t("console.verify.code")}>
                        <Input
                          inputmode="numeric"
                          autocomplete="one-time-code"
                          pattern="[0-9]{6}"
                          maxlength={6}
                          value={verifyCode()}
                          onInput={(event) =>
                            setVerifyCode(event.currentTarget.value.replace(/\D/g, "").slice(0, 6))
                          }
                        />
                      </Field>
                      <div class="row__actions">
                        <Button
                          variant="quiet"
                          disabled={verifyBusy() || verifyCooldown.active()}
                          onClick={() => void requestEmailVerification()}
                        >
                          {verifyCooldown.active()
                            ? `${t("console.verify.resend")} (${verifyCooldown.remaining()}s)`
                            : t("console.verify.resend")}
                        </Button>
                        <Button
                          variant="primary"
                          disabled={verifyBusy() || verifyCode().trim() === ""}
                          onClick={() => void confirmEmailVerification()}
                        >
                          {t("console.verify.action")}
                        </Button>
                      </div>
                    </Show>
                    <Show when={verifyError()}>
                      <Banner tone="error">{verifyError()}</Banner>
                    </Show>
                  </div>
                </Show>

                <Show when={showingExternalVerifyEmail()}>
                  <div class="panel__form">
                    <h4 class="panel__subtitle">{t("console.verify.title")}</h4>
                    <p class="panel__note">{hostIdentity()?.email}</p>
                    <Show
                      when={externalVerifyAllLinked()}
                      fallback={
                        <>
                          <p class="panel__note">{t("console.verify.external.hint")}</p>
                          <div class="row__actions">
                            <For each={externalVerifyCandidates()}>
                              {(provider) => (
                                <Button
                                  variant="quiet"
                                  disabled={
                                    externalIdentities.busy() !== null ||
                                    externalIdentities.loadStatus() === "idle" ||
                                    externalIdentities.loadStatus() === "loading"
                                  }
                                  onClick={() => void externalIdentities.link(provider.id)}
                                >
                                  {t("console.verify.external.action", {
                                    provider: provider.display_name,
                                  })}
                                </Button>
                              )}
                            </For>
                          </div>
                        </>
                      }
                    >
                      <p class="panel__note">
                        {t(
                          externalVerifyHasMatchingLinkedEmail()
                            ? "console.verify.external.relink"
                            : "console.verify.external.mismatch",
                          {
                            email: hostIdentity()?.email ?? "",
                          },
                        )}
                      </p>
                    </Show>
                    <Show when={externalIdentities.linkErrorText()}>
                      {(text) => <Banner tone="error">{text()}</Banner>}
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
                        <Button variant="quiet" disabled={emailBusy()} onClick={openEmailChange}>
                          {t("settings.account.email.action")}
                        </Button>
                      </div>
                    </Show>
                    <Show when={emailChangeOpen()}>
                      <Field label={t("settings.account.email.new")}>
                        <Input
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
                      </Field>
                      <Show when={needsCurrentPassword()}>
                        <Field label={t("settings.account.password.current")}>
                          <PasswordInput
                            name="email_password"
                            autocomplete="current-password"
                            value={emailPassword()}
                            onInput={(event) => setEmailPassword(event.currentTarget.value)}
                            showLabel={t("common.showSecret")}
                            hideLabel={t("common.hideSecret")}
                          />
                        </Field>
                      </Show>
                      <Show when={hostIdentity()?.has_authenticator}>
                        <Field
                          label={t("settings.account.email.authenticator")}
                          hint={
                            emailCodeSent() && emailTotp().length !== 6
                              ? t("settings.account.email.authenticator_resend_hint")
                              : undefined
                          }
                        >
                          <Input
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
                        </Field>
                      </Show>
                      <Show when={emailError()}>
                        <Banner tone="error">{emailError()}</Banner>
                      </Show>
                      <Show when={emailCodeSent()}>
                        <p class="panel__note" role="status">
                          {t("settings.account.email.code_hint")}
                        </p>
                        <Field label={t("settings.account.email.code")}>
                          <Input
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
                        </Field>
                        <div class="panel__foot panel__foot--end">
                          <Button
                            variant="quiet"
                            disabled={emailBusy()}
                            onClick={cancelEmailChange}
                          >
                            {t("common.cancel")}
                          </Button>
                          <Button
                            variant="quiet"
                            disabled={!emailResendReady()}
                            onClick={() => void resendEmailCode()}
                          >
                            {emailCooldown.active()
                              ? `${t("settings.account.email.send")} (${emailCooldown.remaining()}s)`
                              : t("settings.account.email.send")}
                          </Button>
                          <Button variant="primary" type="submit" disabled={!emailConfirmReady()}>
                            {emailBusy()
                              ? t("common.working")
                              : t("settings.account.email.confirm")}
                          </Button>
                        </div>
                      </Show>
                      <Show when={!emailCodeSent()}>
                        <div class="panel__foot panel__foot--end">
                          <Button
                            variant="quiet"
                            disabled={emailBusy()}
                            onClick={cancelEmailChange}
                          >
                            {t("common.cancel")}
                          </Button>
                          <Button variant="primary" type="submit" disabled={!emailRequestReady()}>
                            {emailBusy()
                              ? t("common.working")
                              : props.deployment?.email_delivery
                                ? t("settings.account.email.send")
                                : t("settings.account.email.action")}
                          </Button>
                        </div>
                      </Show>
                    </Show>
                  </form>
                </Show>

                {credentialFactors()}
              </section>
            </Show>

            <section class="settings-account__group" aria-labelledby="settings-account-sessions">
              <h3
                id="settings-account-sessions"
                class="settings-account__group-title"
                tabindex="-1"
              >
                {t("settings.account.sessions")}
              </h3>
              <div
                class="panel__form"
                aria-busy={
                  props.sessionsStatus === "idle" || props.sessionsStatus === "loading"
                    ? "true"
                    : "false"
                }
              >
                <Show when={props.sessionError}>
                  <Banner tone="error">{props.sessionError}</Banner>
                </Show>
                <Show when={sessionsNote()}>
                  <Banner tone="success" role="status">
                    {sessionsNote()}
                  </Banner>
                </Show>
                <Show when={props.sessionsStatus === "idle" || props.sessionsStatus === "loading"}>
                  <LoadingState label={t("settings.account.sessions.loading")} />
                </Show>
                <Show when={props.sessionsStatus === "error"}>
                  <Banner
                    tone="error"
                    action={
                      <Button disabled={props.busy} onClick={() => void props.onRefreshSessions()}>
                        {t("settings.account.sessions.retry")}
                      </Button>
                    }
                  >
                    {t("settings.account.sessions.error")}
                  </Banner>
                </Show>
                <Show when={props.sessionsStatus === "ready"}>
                  <Show
                    when={props.sessions.length > 0}
                    fallback={
                      <EmptyState
                        align="start"
                        size="sm"
                        title={t("settings.account.sessions.empty")}
                      />
                    }
                  >
                    <Show when={currentSession()}>
                      {(session) => (
                        <section
                          class="settings-account__sessions-block"
                          aria-labelledby="settings-account-current-session"
                        >
                          <h4
                            id="settings-account-current-session"
                            class="settings-account__subhead"
                          >
                            {t("settings.account.session.current")}
                          </h4>
                          <div class="rows">{sessionRow(session())}</div>
                        </section>
                      )}
                    </Show>
                    <section
                      class="settings-account__sessions-block"
                      aria-labelledby="settings-account-other-sessions"
                    >
                      <h4
                        id="settings-account-other-sessions"
                        class="settings-account__subhead"
                        tabindex="-1"
                      >
                        {t("settings.account.session.others")}{" "}
                        <span class="settings-account__count">{otherSessions().length}</span>
                      </h4>
                      <Show
                        when={otherSessions().length > 0}
                        fallback={<p class="rows__empty">{t("settings.account.sessions.empty")}</p>}
                      >
                        <div class="rows" id="settings-account-sessions-list">
                          <For each={visibleOtherSessions()}>{sessionRow}</For>
                        </div>
                        <Show when={currentSession() && otherSessions().length > 3}>
                          <Button
                            variant="ghost"
                            class="settings-account__sessions-toggle"
                            iconEnd={otherSessionsOpen() ? "chevron-up" : "chevron-down"}
                            ariaExpanded={otherSessionsOpen()}
                            ariaControls="settings-account-sessions-list"
                            onClick={() => setOtherSessionsOpen(!otherSessionsOpen())}
                          >
                            {otherSessionsOpen()
                              ? t("settings.account.sessions.less")
                              : t("settings.account.sessions.more", {
                                  count: otherSessions().length - 3,
                                })}
                          </Button>
                        </Show>
                      </Show>
                      <Show when={canRevokeOthers()}>
                        <InlineConfirm
                          armed={armedOthers()}
                          label={t("settings.account.signOut.others")}
                          actionClass="settings-account__session-wide"
                          confirmLabel={t("settings.account.signOut.others.confirm")}
                          hint={t("settings.account.signOut.others.hint", {
                            count: otherSessions().length,
                          })}
                          disabled={props.busy}
                          onArm={() => {
                            setArmedSignOutEverywhere(false);
                            setArmedOthers(true);
                          }}
                          onCancel={() => setArmedOthers(false)}
                          onConfirm={revokeOthers}
                        />
                      </Show>
                    </section>
                  </Show>
                </Show>
                <div class="settings-account__signout">
                  <Show
                    when={lockedOutNotice() === null}
                    fallback={
                      <p class="settings-account__session-locked panel__note">
                        {lockedOutNotice()}
                      </p>
                    }
                  >
                    {signOutControls()}
                  </Show>
                </div>
              </div>
            </section>

            <Show when={!soloLocal()}>{devicesGroup()}</Show>

            <Show when={soloLocal()}>
              <section
                class="settings-account__group"
                aria-label={t("settings.account.loginMethods")}
              >
                <Disclosure
                  title={t("settings.account.loginMethods")}
                  class="settings-account__login-methods"
                >
                  {credentialFactors()}
                </Disclosure>
              </section>
            </Show>
          </section>
        }
      >
        <PhoneConnectSection
          deployment={props.deployment}
          inline
          open
          onOpenChange={(open) => {
            if (!open) closePhone();
          }}
          onOpenChannels={props.onOpenChannels}
        />
      </Show>
    </Show>
  );
}
