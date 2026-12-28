import { createMemo, createSignal, For, Loading, Show } from "solid-js";
import { type DeploymentConfig, type HostAccount, isLocalDeployment } from "@/shared/api/wire";
import {
  appDownloadStateFrom,
  GetAppsDialog,
  getAppsEntry,
  type LoginPlatform,
  loginPlatformEntries,
  resolveAppGuide,
} from "@/shared/client-apps";
import { ApiError, api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { currentClientEnvironment, getPasskey, passkeySupported } from "@/shared/lib/browser";
import { browserLocation } from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import PasswordInput from "@/shared/ui/PasswordInput";
import AlternateSpaceNameForm from "./AlternateSpaceNameForm";
import AuthShell from "./AuthShell";
import { createResendCooldown } from "./cooldown";
import ExternalProviders from "./ExternalProviders";
import { clearOAuthError, oauthErrorCode, oauthErrorText } from "./external";
import InAppBrowserNotice from "./InAppBrowserNotice";
import {
  authHomeHref,
  clearFragment,
  entryError,
  formatDeviceCode,
  identifierLabel,
  normalizeCode,
  openAnswer,
  safeReturnTo,
} from "./model";

export interface LoginViewProps {
  config: DeploymentConfig | null;
  returnTo?: string;
  deviceCode?: string | null;
  /** The Space invitation this sign-in accepts once the Account exists. */
  invitationToken?: string;
  /**
   * The Account invitation this sign-in redeems. It is kept apart from
   * `invitationToken` (a Space invitation) because the two finish differently.
   */
  accountInvitationToken?: string;
  clearFragmentOnSubmit?: boolean;
  /**
   * Where a reader without an Account starts an invited registration. An
   * invite-only Deployment has no sign-up of its own, so without this path the
   * page leaves a new invited Account with no way in.
   */
  inviteRegisterHref?: string;
  /** Switches back to an in-page invitation registration view (e.g. JoinView). */
  onInviteRegister?: () => void;
  onAuthed?: (account: HostAccount) => void | Promise<void>;
}

type AuthMode = "password" | "otp" | "register";

export default function LoginView(props: LoginViewProps) {
  // A Deployment that turns password sign-in off admits people through the
  // other methods it configured: an identity provider, a passkey, or an
  // emailed code.
  const passwordLogin = () => props.config?.password_login !== false;
  const openRegistration = () =>
    passwordLogin() &&
    !isLocalDeployment(props.config) &&
    props.config?.registration_mode === "open" &&
    !props.invitationToken;
  const emailOtpEnabled = () => props.config?.email_otp_enabled === true;
  // An email code leads whenever there is no password form to lead with (a
  // Deployment with password sign-in off), and open registration leads with it
  // as well. Every other entry point still opens on the password it has always
  // used.
  const [mode, setMode] = createSignal<AuthMode>(() =>
    emailOtpEnabled() && (!passwordLogin() || openRegistration()) ? "otp" : "password",
  );
  const [identifier, setIdentifier] = createSignal("");
  const [passkeyIdentifierOpen, setPasskeyIdentifierOpen] = createSignal(false);
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [emailCode, setEmailCode] = createSignal("");
  const [emailCodeSent, setEmailCodeSent] = createSignal(false);
  const [sendingCode, setSendingCode] = createSignal(false);
  const [challenge, setChallenge] = createSignal<string | null>(null);
  const [totp, setTotp] = createSignal("");
  const [pending, setPending] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [note, setNote] = createSignal<string | null>(null);
  const [nameTakenAccount, setNameTakenAccount] = createSignal<HostAccount | null>(null);
  const cooldown = createResendCooldown(60);
  const browserPasskey = createMemo(passkeySupported);
  // One quiet line under the form leads to the Get the app dialog. A signed-out
  // page knows its Deployment only through the config the Control Plane
  // answered, so that is every fact it hands on.
  const [appsOpen, setAppsOpen] = createSignal(false);
  const [appsPlatform, setAppsPlatform] = createSignal<LoginPlatform | undefined>(undefined);
  const clientEnv = currentClientEnvironment();
  const pageLocation = {
    origin: window.location.origin,
    protocol: window.location.protocol,
    hostname: window.location.hostname,
  };
  const downloads = createMemo(() => appDownloadStateFrom(props.config));
  const appEntry = createMemo(() =>
    getAppsEntry(
      clientEnv,
      resolveAppGuide({
        env: clientEnv,
        deployment: props.config ?? { root_origin: window.location.origin },
        downloads: downloads(),
        location: pageLocation,
      }),
    ),
  );
  // Desktop browsers show a quiet monochrome row of platform icons with hover
  // tooltips; touch mobile platforms keep a plain text link because touch has
  // no hover tooltips.
  const isMobilePlatform = clientEnv.platform === "ios" || clientEnv.platform === "android";
  const platformEntries = createMemo(() =>
    isMobilePlatform || appEntry() === null
      ? []
      : loginPlatformEntries(downloads(), pageLocation, clientEnv),
  );
  const needsCode = () => challenge() !== null;
  const canUsePasskey = () =>
    (!passwordLogin() || mode() === "password") &&
    props.config?.passkey_enabled === true &&
    !needsCode() &&
    browserPasskey();
  const passkeyUnavailable = () =>
    (!passwordLogin() || mode() === "password") &&
    props.config?.passkey_enabled === true &&
    !needsCode() &&
    !browserPasskey();
  const showPasskeyIdentifier = () =>
    !passwordLogin() && mode() !== "otp" && canUsePasskey() && passkeyIdentifierOpen();
  const showIdentifierField = () => passwordLogin() || mode() === "otp" || showPasskeyIdentifier();
  const emailOnlyIdentifier = () =>
    mode() === "otp" ||
    (props.config?.require_email === true &&
      (mode() === "register" || (props.config?.external_providers?.length ?? 0) === 0));
  // The wait is appended to the button's own words instead of a second key, so
  // every translated label keeps its wording and only the seconds change.
  const withCooldown = (label: string) =>
    cooldown.active() ? `${label} (${cooldown.remaining()}s)` : label;
  // The callback returns here with the failure it recorded. The reader sees it
  // once; the address bar drops it on the next tick so a reload stays quiet.
  const initialOAuthError = oauthErrorCode();
  const [oauthError] = createSignal(initialOAuthError);
  if (initialOAuthError !== null) clearOAuthError();
  const externalReturnTo = () =>
    props.returnTo ?? new URLSearchParams(window.location.search).get("return_to") ?? undefined;
  // An invitation token reaches this page through its props, never the query:
  // the Control Plane reads it only from a POST body. A query value a stale
  // link still carries is ignored, exactly as the Control Plane ignores it.
  const externalInvite = () => props.accountInvitationToken;
  const externalSpaceInvite = () => props.invitationToken;
  const noSignInMethod = () =>
    !passwordLogin() &&
    (props.config?.external_providers?.length ?? 0) === 0 &&
    props.config?.passkey_enabled !== true &&
    !emailOtpEnabled();

  function switchMode(next: AuthMode) {
    setMode(next);
    setPasskeyIdentifierOpen(false);
    setChallenge(null);
    setTotp("");
    setEmailCode("");
    setEmailCodeSent(false);
    setError(null);
    setNote(null);
    cooldown.reset();
  }

  function restoreReturn() {
    const target = safeReturnTo(props.returnTo ?? "");
    if (target !== "") window.history.replaceState(window.history.state, "", target);
  }

  async function finish(account: HostAccount, spaceUrl?: string) {
    setPassword("");
    setTotp("");
    setEmailCode("");
    // A desktop connect started this sign-in: its code rides in the query, and
    // the invitation's acceptance returns there so the approval can finish.
    const deviceCode = new URLSearchParams(window.location.search).get("device")?.trim() ?? "";
    restoreReturn();
    if (props.invitationToken) {
      try {
        const answer = await api.acceptSpaceInvitation(props.invitationToken);
        clearFragment();
        if (deviceCode !== "") {
          browserLocation.assign(`/device?code=${encodeURIComponent(deviceCode)}`);
          return;
        }
        openAnswer(answer.url);
        return;
      } catch (reason) {
        if (reason instanceof ApiError && reason.code === "name_taken") {
          clearFragment();
          const body = reason.body;
          const responseAccount =
            body && typeof body === "object" && "account" in body
              ? ((body as { account?: HostAccount }).account ?? null)
              : null;
          setNameTakenAccount(responseAccount ?? account);
          return;
        }
        throw reason;
      }
    }
    if (props.clearFragmentOnSubmit) clearFragment();
    if (spaceUrl && !props.returnTo) {
      openAnswer(spaceUrl);
      return;
    }
    await props.onAuthed?.(account);
  }

  function backToPassword() {
    setChallenge(null);
    setTotp("");
    setEmailCodeSent(false);
    setEmailCode("");
    setError(null);
    setNote(null);
  }

  async function sendEmailOtp() {
    if (pending() || sendingCode() || identifier().trim() === "") return;
    setSendingCode(true);
    setError(null);
    setNote(null);
    try {
      await api.requestLoginCode(identifier().trim());
      setEmailCodeSent(true);
      setNote(t("auth.otp.sent"));
      cooldown.start();
    } catch (reason) {
      setError(
        entryError(
          reason,
          mode() === "register" ? "register" : "login",
          props.config?.require_email,
        ),
      );
    } finally {
      setSendingCode(false);
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (pending()) return;
    if (!passwordLogin() && mode() !== "otp") {
      if (canUsePasskey()) void signInWithPasskey();
      return;
    }
    setError(null);
    setNote(null);
    setPending(true);
    try {
      if (needsCode()) {
        const account = await api.loginAuthenticator(challenge() ?? "", totp());
        await finish(account);
        return;
      }
      if (mode() === "otp") {
        if (!emailCodeSent()) {
          await api.requestLoginCode(identifier().trim());
          setEmailCodeSent(true);
          setNote(t("auth.otp.sent"));
          cooldown.start();
          return;
        }
        const result = await api.verifyLoginCode(identifier().trim(), emailCode().trim());
        if ("authenticator_required" in result || "totp_required" in result) {
          setChallenge(result.challenge);
          setTotp("");
          return;
        }
        await finish(result, result.url);
        return;
      }
      if (mode() === "register") {
        const isEmail = props.config?.require_email === true;
        const result = await api.registerOpen({
          ...(isEmail ? { email: identifier().trim() } : { username: identifier().trim() }),
          ...(displayName().trim() ? { display_name: displayName().trim() } : {}),
          password: password(),
          ...(emailOtpEnabled() ? { code: emailCode().trim() } : {}),
        });
        await finish(result, result.url);
        return;
      }
      const result = await api.login(identifier().trim(), password());
      if ("authenticator_required" in result || "totp_required" in result) {
        setChallenge(result.challenge);
        setTotp("");
        return;
      }
      await finish(result);
    } catch (reason) {
      if (reason instanceof ApiError && reason.code === "challenge_expired") {
        backToPassword();
        setNote(t("auth.authenticator.timeout"));
      } else {
        setError(
          entryError(
            reason,
            mode() === "register" ? "register" : "login",
            props.config?.require_email,
          ),
        );
      }
    } finally {
      setPending(false);
    }
  }

  async function resend() {
    if (pending() || password() === "") return;
    setPending(true);
    setError(null);
    try {
      const result = await api.login(identifier().trim(), password());
      if ("authenticator_required" in result || "totp_required" in result) {
        setChallenge(result.challenge);
        setTotp("");
        setNote(t("auth.authenticator.resent"));
      } else {
        await finish(result);
      }
    } catch (reason) {
      setError(entryError(reason, "login", props.config?.require_email));
    } finally {
      setPending(false);
    }
  }

  async function signInWithPasskey() {
    if (pending()) return;
    setPending(true);
    setError(null);
    setNote(null);
    try {
      const value = identifier().trim();
      const started = await api.passkeyLoginStart(value === "" ? undefined : value);
      const credential = await getPasskey(started.options);
      if (credential === null) {
        setNote(t("auth.passkey.cancelled"));
        return;
      }
      await finish(await api.passkeyLoginFinish(started.challenge, credential));
    } catch (reason) {
      if (reason instanceof DOMException && reason.name === "NotAllowedError") {
        setNote(t("auth.passkey.cancelled"));
      } else if (reason instanceof ApiError && (reason.status === 401 || reason.status === 404)) {
        setNote(t("auth.passkey.refused"));
      } else {
        setError(entryError(reason, "login", props.config?.require_email));
      }
    } finally {
      setPending(false);
    }
  }

  const title = () => {
    if (nameTakenAccount()) return t("auth.spaceInvite.nameTakenTitle");
    if (needsCode()) return t("auth.authenticator.title");
    if (mode() === "otp") {
      return openRegistration() ? t("auth.otp.titleOpen") : t("auth.otp.title");
    }
    if (mode() === "register") return t("auth.register.title");
    return t("auth.login.title");
  };

  const hint = () => {
    if (nameTakenAccount()) {
      return t("auth.spaceInvite.nameTakenHint", {
        account: nameTakenAccount()?.email ?? nameTakenAccount()?.username ?? "",
      });
    }
    if (
      !passwordLogin() &&
      mode() !== "otp" &&
      (props.config?.external_providers?.length ?? 0) > 0
    ) {
      return t("auth.external.hint");
    }
    if (needsCode()) return t("auth.authenticator.hint");
    if (mode() === "otp") {
      return openRegistration() ? t("auth.otp.hintOpen") : t("auth.otp.hint");
    }
    if (mode() === "register") return t("auth.register.hint");
    return undefined;
  };

  const submitLabel = () => {
    if (pending()) return t("auth.working");
    if (needsCode()) return t("auth.authenticator.action");
    if (mode() === "otp") return emailCodeSent() ? t("auth.otp.action") : t("auth.otp.send");
    if (mode() === "register") return t("auth.register.action");
    return t("auth.login.action");
  };

  return (
    <AuthShell title={title()} hint={hint()} homeHref={authHomeHref(props.config)}>
      <Show when={props.deviceCode}>
        {(code) => (
          <Banner tone="info" class="auth__banner">
            {t("device.signin.banner", { code: formatDeviceCode(code()) })}
          </Banner>
        )}
      </Show>
      <InAppBrowserNotice />
      <Show
        when={nameTakenAccount()}
        fallback={
          <>
            <Show when={oauthError()}>
              {(code) => (
                <Banner tone="error" class="auth__oauth-error">
                  {oauthErrorText(code(), props.config?.email_delivery)}
                </Banner>
              )}
            </Show>
            <Show when={noSignInMethod()}>
              <Banner tone="error">{t("auth.external.noneAvailable")}</Banner>
            </Show>
            <Show when={!needsCode() && (props.config?.external_providers?.length ?? 0) > 0}>
              <ExternalProviders
                providers={props.config?.external_providers ?? []}
                returnTo={externalReturnTo()}
                invite={externalInvite()}
                spaceInvite={externalSpaceInvite()}
                disabled={pending()}
              />
              <Show when={passwordLogin() || mode() === "otp" || canUsePasskey()}>
                <div class="auth__divider">{t("auth.external.divider")}</div>
              </Show>
            </Show>
            <form
              class="form"
              aria-busy={pending() ? "true" : "false"}
              onSubmit={(event) => void submit(event)}
            >
              <Show
                when={needsCode()}
                fallback={
                  <>
                    <Show when={showIdentifierField()}>
                      <Field
                        label={identifierLabel(props.config)}
                        hint={
                          mode() === "register" && emailOtpEnabled()
                            ? t("auth.verification.hint")
                            : undefined
                        }
                      >
                        <div class="auth__email-row">
                          <Input
                            class="auth__email-input"
                            name="identifier"
                            type={emailOnlyIdentifier() ? "email" : "text"}
                            autocomplete={emailOnlyIdentifier() ? "email" : "username"}
                            autocapitalize="none"
                            spellcheck={false}
                            maxlength={254}
                            required={passwordLogin() || mode() === "otp"}
                            autofocus={showPasskeyIdentifier()}
                            disabled={pending()}
                            value={identifier()}
                            onInput={(event) => {
                              setIdentifier(event.currentTarget.value);
                              cooldown.reset();
                              if (emailCodeSent()) {
                                setEmailCodeSent(false);
                                setEmailCode("");
                              }
                            }}
                          />
                          <Show when={mode() === "register" && emailOtpEnabled()}>
                            <Button
                              class="auth__email-send"
                              variant={emailCodeSent() ? "quiet" : "soft"}
                              type="button"
                              disabled={
                                pending() ||
                                sendingCode() ||
                                cooldown.active() ||
                                identifier().trim() === ""
                              }
                              onClick={() => void sendEmailOtp()}
                            >
                              {sendingCode()
                                ? t("auth.working")
                                : withCooldown(
                                    emailCodeSent()
                                      ? t("auth.verification.resend")
                                      : t("auth.verification.send"),
                                  )}
                            </Button>
                          </Show>
                        </div>
                      </Field>
                    </Show>
                    <Show when={mode() === "otp" && emailCodeSent()}>
                      <Field label={t("auth.verification.code")}>
                        <Input
                          class="mono"
                          name="email_code"
                          inputmode="numeric"
                          autocomplete="one-time-code"
                          pattern="[0-9]{6}"
                          maxlength={6}
                          required
                          disabled={pending()}
                          autofocus
                          value={emailCode()}
                          onInput={(event) =>
                            setEmailCode(normalizeCode(event.currentTarget.value))
                          }
                        />
                      </Field>
                    </Show>
                    <Show when={mode() === "register" && emailOtpEnabled() && emailCodeSent()}>
                      <Field label={t("auth.verification.code")}>
                        <Input
                          class="mono"
                          name="register_code"
                          inputmode="numeric"
                          autocomplete="one-time-code"
                          pattern="[0-9]{6}"
                          maxlength={6}
                          required
                          disabled={pending()}
                          value={emailCode()}
                          onInput={(event) =>
                            setEmailCode(normalizeCode(event.currentTarget.value))
                          }
                        />
                      </Field>
                    </Show>
                    <Show when={mode() === "register"}>
                      <Field label={t("auth.register.displayName")}>
                        <Input
                          name="display_name"
                          autocomplete="name"
                          maxlength={64}
                          disabled={pending()}
                          value={displayName()}
                          onInput={(event) => setDisplayName(event.currentTarget.value)}
                        />
                      </Field>
                    </Show>
                    <Show when={mode() !== "otp" && passwordLogin()}>
                      <Field label={t("auth.password")}>
                        <PasswordInput
                          name="password"
                          autocomplete={mode() === "register" ? "new-password" : "current-password"}
                          minlength={mode() === "register" ? 8 : undefined}
                          required
                          disabled={pending()}
                          value={password()}
                          onInput={(event) => setPassword(event.currentTarget.value)}
                          showLabel={t("common.showSecret")}
                          hideLabel={t("common.hideSecret")}
                        />
                      </Field>
                    </Show>
                  </>
                }
              >
                <Field label={t("auth.authenticator.code")}>
                  <Input
                    class="mono"
                    name="totp"
                    inputmode="numeric"
                    autocomplete="one-time-code"
                    pattern="[0-9]{6}"
                    maxlength={6}
                    required
                    disabled={pending()}
                    autofocus
                    value={totp()}
                    onInput={(event) =>
                      setTotp(event.currentTarget.value.replace(/\D/g, "").slice(0, 6))
                    }
                  />
                </Field>
              </Show>
              <Show when={note()}>{(message) => <Banner tone="info">{message()}</Banner>}</Show>
              <Show when={error()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
              <Show when={passwordLogin() || mode() === "otp"}>
                <Button
                  variant="primary"
                  wide
                  type="submit"
                  disabled={
                    pending() || (mode() === "register" && emailOtpEnabled() && !emailCodeSent())
                  }
                >
                  {submitLabel()}
                </Button>
              </Show>
              <Show when={needsCode()}>
                <div class="auth__actions">
                  <Button
                    variant="link"
                    type="button"
                    disabled={pending()}
                    onClick={backToPassword}
                  >
                    {t("auth.authenticator.back")}
                  </Button>
                  <Show when={mode() === "password"}>
                    <Button
                      variant="link"
                      type="button"
                      disabled={pending()}
                      onClick={() => void resend()}
                    >
                      {t("auth.authenticator.resend")}
                    </Button>
                  </Show>
                </div>
              </Show>
              <Show when={!needsCode() && mode() === "otp" && emailCodeSent()}>
                <div class="auth__actions">
                  <Button
                    variant="link"
                    type="button"
                    disabled={pending() || sendingCode() || cooldown.active()}
                    onClick={() => void sendEmailOtp()}
                  >
                    {withCooldown(t("auth.verification.resend"))}
                  </Button>
                </div>
              </Show>
              <Show when={canUsePasskey()}>
                <Button
                  variant={passwordLogin() || mode() === "otp" ? "link" : "quiet"}
                  wide={!passwordLogin() && mode() !== "otp"}
                  type="button"
                  disabled={pending()}
                  onClick={() => void signInWithPasskey()}
                >
                  {t("auth.passkey.action")}
                </Button>
              </Show>
              <Show
                when={
                  !passwordLogin() &&
                  mode() !== "otp" &&
                  canUsePasskey() &&
                  !passkeyIdentifierOpen()
                }
              >
                <Button
                  variant="link"
                  type="button"
                  disabled={pending()}
                  onClick={() => setPasskeyIdentifierOpen(true)}
                >
                  {t("auth.passkey.withIdentifier")}
                </Button>
              </Show>
              <Show when={passkeyUnavailable()}>
                <p class="field__hint" role="status">
                  {passwordLogin()
                    ? t("auth.passkey.browserUnavailable")
                    : t("auth.external.passkeyUnavailable")}
                </p>
              </Show>
              <Show
                when={
                  !needsCode() && emailOtpEnabled() && (passwordLogin() || mode() === "password")
                }
              >
                <Button
                  variant="link"
                  type="button"
                  disabled={pending()}
                  onClick={() => switchMode(mode() === "otp" ? "password" : "otp")}
                >
                  {mode() === "otp"
                    ? t("auth.otp.usePassword")
                    : openRegistration()
                      ? t("auth.otp.useCodeOpen")
                      : t("auth.otp.useCode")}
                </Button>
              </Show>
              <Show when={!needsCode() && openRegistration()}>
                <Button
                  variant="link"
                  type="button"
                  disabled={pending()}
                  onClick={() => switchMode(mode() === "register" ? "password" : "register")}
                >
                  {mode() === "register"
                    ? t("auth.register.haveAccount")
                    : t("auth.register.switch")}
                </Button>
              </Show>
            </form>
            <Show
              when={
                passwordLogin() &&
                mode() === "password" &&
                props.config?.require_email === true &&
                props.config.email_delivery === true
              }
            >
              <Button variant="link" href="/reset" class="auth__link">
                {t("console.login.forgot")}
              </Button>
            </Show>
            <Show when={props.inviteRegisterHref}>
              {(href) => (
                <Button variant="link" href={href()} class="auth__link auth__link--invite">
                  {t("auth.login.inviteRegister")}
                </Button>
              )}
            </Show>
            <Show when={!props.inviteRegisterHref && props.onInviteRegister}>
              {(onBack) => (
                <Button
                  variant="link"
                  type="button"
                  class="auth__link auth__link--invite"
                  onClick={() => onBack()()}
                >
                  {t("auth.login.inviteRegister")}
                </Button>
              )}
            </Show>
            <Show
              when={platformEntries().length > 0}
              fallback={
                <Show when={appEntry()}>
                  {(entry) => (
                    <Button
                      variant="link"
                      type="button"
                      class="auth__link"
                      disabled={pending()}
                      onClick={() => {
                        setAppsPlatform(undefined);
                        setAppsOpen(true);
                      }}
                    >
                      {t(
                        entry().label === "clientApps.title"
                          ? "clientApps.login.entry"
                          : entry().label,
                      )}
                    </Button>
                  )}
                </Show>
              }
            >
              <section class="auth__platforms" aria-label={t("clientApps.title")}>
                <For each={platformEntries()}>
                  {(item) => (
                    <IconButton
                      icon={item.icon}
                      size="sm"
                      label={t(item.label)}
                      disabled={pending()}
                      onClick={() => {
                        setAppsPlatform(item.platform);
                        setAppsOpen(true);
                      }}
                    />
                  )}
                </For>
              </section>
            </Show>
          </>
        }
      >
        {(account) => (
          <AlternateSpaceNameForm token={props.invitationToken ?? ""} account={account()} />
        )}
      </Show>
      <Show when={appsOpen()}>
        <Loading fallback={null}>
          <GetAppsDialog
            deployment={props.config ?? { root_origin: window.location.origin }}
            downloads={downloads()}
            location={pageLocation}
            env={clientEnv}
            initialPlatform={appsPlatform()}
            onClose={() => {
              setAppsOpen(false);
              setAppsPlatform(undefined);
            }}
          />
        </Loading>
      </Show>
    </AuthShell>
  );
}
