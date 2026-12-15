import { createMemo, createSignal, Show } from "solid-js";
import {
  ApiError,
  api,
  type DeploymentConfig,
  type HostAccount,
  isLocalDeployment,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { getPasskey, passkeySupported } from "@/shared/lib/webauthn";
import AlternateSpaceNameForm from "./AlternateSpaceNameForm";
import AuthShell from "./AuthShell";
import { createResendCooldown } from "./cooldown";
import ExternalProviders from "./ExternalProviders";
import { clearOAuthError, oauthErrorCode, oauthErrorText } from "./external";
import {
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
  const emailOtpEnabled = () => props.config?.email_otp_enabled === true && !props.invitationToken;
  // An email code leads whenever there is no password form to lead with (a
  // Deployment with password sign-in off), and open registration leads with it
  // as well. Every other entry point still opens on the password it has always
  // used.
  const [mode, setMode] = createSignal<AuthMode>(
    emailOtpEnabled() && (!passwordLogin() || openRegistration()) ? "otp" : "password",
  );
  const [identifier, setIdentifier] = createSignal("");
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
      clearFragment();
      try {
        const answer = await api.acceptSpaceInvitation(props.invitationToken);
        if (deviceCode !== "") {
          browserLocation.assign(`/device?code=${encodeURIComponent(deviceCode)}`);
          return;
        }
        openAnswer(answer.url);
        return;
      } catch (reason) {
        if (reason instanceof ApiError && reason.code === "name_taken") {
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
    if (!passwordLogin() && mode() !== "otp") return;
    if (props.invitationToken || props.clearFragmentOnSubmit) clearFragment();
    setError(null);
    setNote(null);
    setPending(true);
    try {
      if (needsCode()) {
        const account = await api.loginTotp(challenge() ?? "", totp());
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
        if ("totp_required" in result) {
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
      if ("totp_required" in result) {
        setChallenge(result.challenge);
        setTotp("");
        return;
      }
      await finish(result);
    } catch (reason) {
      if (reason instanceof ApiError && reason.code === "challenge_expired") {
        backToPassword();
        setNote(t("auth.totp.timeout"));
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
      if ("totp_required" in result) {
        setChallenge(result.challenge);
        setTotp("");
        setNote(t("auth.totp.resent"));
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
    if (pending() || identifier().trim() === "") return;
    if (props.invitationToken || props.clearFragmentOnSubmit) clearFragment();
    setPending(true);
    setError(null);
    setNote(null);
    try {
      const started = await api.passkeyLoginStart(identifier().trim());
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
    if (needsCode()) return t("auth.totp.title");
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
    if (needsCode()) return t("auth.totp.hint");
    if (mode() === "otp") {
      return openRegistration() ? t("auth.otp.hintOpen") : t("auth.otp.hint");
    }
    if (mode() === "register") return t("auth.register.hint");
    return t(props.config?.ux_mode === "single" ? "auth.login.hint" : "auth.login.hint.deployment");
  };

  const submitLabel = () => {
    if (pending()) return t("auth.working");
    if (needsCode()) return t("auth.totp.action");
    if (mode() === "otp") return emailCodeSent() ? t("auth.otp.action") : t("auth.otp.send");
    if (mode() === "register") return t("auth.register.action");
    return t("auth.login.action");
  };

  return (
    <AuthShell title={title()} hint={hint()}>
      <Show when={props.deviceCode}>
        {(code) => (
          <div class="banner auth__banner" role="status">
            {t("device.signin.banner", { code: formatDeviceCode(code()) })}
          </div>
        )}
      </Show>
      <Show
        when={nameTakenAccount()}
        fallback={
          <>
            <Show when={oauthError()}>
              {(code) => (
                <p class="form__error" role="alert">
                  {oauthErrorText(code())}
                </p>
              )}
            </Show>
            <Show when={noSignInMethod()}>
              <p class="form__error" role="alert">
                {t("auth.external.noneAvailable")}
              </p>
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
                    <Show when={passwordLogin() || canUsePasskey() || mode() === "otp"}>
                      <label class="field">
                        <span class="field__label">{identifierLabel(props.config)}</span>
                        <input
                          class="input"
                          name="identifier"
                          type={props.config?.require_email === true ? "email" : "text"}
                          autocomplete={props.config?.require_email === true ? "email" : "username"}
                          autocapitalize="none"
                          spellcheck={false}
                          maxlength={254}
                          required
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
                      </label>
                    </Show>
                    <Show when={mode() === "otp" && emailCodeSent()}>
                      <label class="field">
                        <span class="field__label">{t("auth.verification.code")}</span>
                        <input
                          class="input mono"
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
                      </label>
                    </Show>
                    <Show when={mode() === "register" && emailOtpEnabled()}>
                      <div class="auth__actions">
                        <button
                          class="btn btn--quiet"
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
                        </button>
                      </div>
                      <Show when={emailCodeSent()}>
                        <label class="field">
                          <span class="field__label">{t("auth.verification.code")}</span>
                          <input
                            class="input mono"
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
                        </label>
                      </Show>
                    </Show>
                    <Show when={mode() === "register"}>
                      <label class="field">
                        <span class="field__label">{t("auth.register.displayName")}</span>
                        <input
                          class="input"
                          name="display_name"
                          autocomplete="name"
                          maxlength={64}
                          disabled={pending()}
                          value={displayName()}
                          onInput={(event) => setDisplayName(event.currentTarget.value)}
                        />
                      </label>
                    </Show>
                    <Show when={mode() !== "otp" && passwordLogin()}>
                      <label class="field">
                        <span class="field__label">{t("auth.password")}</span>
                        <input
                          class="input"
                          name="password"
                          type="password"
                          autocomplete={mode() === "register" ? "new-password" : "current-password"}
                          minlength={mode() === "register" ? 8 : undefined}
                          required
                          disabled={pending()}
                          value={password()}
                          onInput={(event) => setPassword(event.currentTarget.value)}
                        />
                      </label>
                    </Show>
                  </>
                }
              >
                <label class="field">
                  <span class="field__label">{t("auth.totp.code")}</span>
                  <input
                    class="input mono"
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
                </label>
              </Show>
              <Show when={note()}>
                {(message) => (
                  <p class="field__hint" role="status">
                    {message()}
                  </p>
                )}
              </Show>
              <Show when={error()}>
                {(message) => (
                  <p class="form__error" role="alert">
                    {message()}
                  </p>
                )}
              </Show>
              <Show when={passwordLogin() || mode() === "otp"}>
                <button
                  class="btn btn--primary btn--wide"
                  type="submit"
                  disabled={
                    pending() || (mode() === "register" && emailOtpEnabled() && !emailCodeSent())
                  }
                >
                  {submitLabel()}
                </button>
              </Show>
              <Show when={needsCode()}>
                <div class="auth__actions">
                  <button
                    class="link-btn"
                    type="button"
                    disabled={pending()}
                    onClick={backToPassword}
                  >
                    {t("auth.totp.back")}
                  </button>
                  <Show when={mode() === "password"}>
                    <button
                      class="link-btn"
                      type="button"
                      disabled={pending()}
                      onClick={() => void resend()}
                    >
                      {t("auth.totp.resend")}
                    </button>
                  </Show>
                </div>
              </Show>
              <Show when={!needsCode() && mode() === "otp" && emailCodeSent()}>
                <div class="auth__actions">
                  <button
                    class="link-btn"
                    type="button"
                    disabled={pending() || sendingCode() || cooldown.active()}
                    onClick={() => void sendEmailOtp()}
                  >
                    {withCooldown(t("auth.verification.resend"))}
                  </button>
                </div>
              </Show>
              <Show when={canUsePasskey()}>
                <button
                  class="link-btn"
                  type="button"
                  disabled={pending() || identifier().trim() === ""}
                  onClick={() => void signInWithPasskey()}
                >
                  {t("auth.passkey.action")}
                </button>
              </Show>
              <Show when={passkeyUnavailable()}>
                <p class="field__hint" role="status">
                  {passwordLogin()
                    ? t("auth.passkey.browserUnavailable")
                    : t("auth.external.passkeyUnavailable")}
                </p>
              </Show>
              <Show when={!needsCode()}>
                <ExternalProviders
                  providers={props.config?.external_providers ?? []}
                  returnTo={externalReturnTo()}
                  invite={externalInvite()}
                  spaceInvite={externalSpaceInvite()}
                  disabled={pending()}
                />
              </Show>
              <Show
                when={
                  !needsCode() && emailOtpEnabled() && (passwordLogin() || mode() === "password")
                }
              >
                <button
                  class="link-btn"
                  type="button"
                  disabled={pending()}
                  onClick={() => switchMode(mode() === "otp" ? "password" : "otp")}
                >
                  {mode() === "otp"
                    ? t("auth.otp.usePassword")
                    : openRegistration()
                      ? t("auth.otp.useCodeOpen")
                      : t("auth.otp.useCode")}
                </button>
              </Show>
              <Show when={!needsCode() && openRegistration()}>
                <button
                  class="link-btn"
                  type="button"
                  disabled={pending()}
                  onClick={() => switchMode(mode() === "register" ? "password" : "register")}
                >
                  {mode() === "register"
                    ? t("auth.register.haveAccount")
                    : t("auth.register.switch")}
                </button>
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
              <a class="auth__link" href="/reset">
                {t("console.login.forgot")}
              </a>
            </Show>
            <Show when={props.inviteRegisterHref}>
              {(href) => (
                <a class="auth__link auth__link--invite" href={href()}>
                  {t("auth.login.inviteRegister")}
                </a>
              )}
            </Show>
          </>
        }
      >
        {(account) => (
          <AlternateSpaceNameForm token={props.invitationToken ?? ""} account={account()} />
        )}
      </Show>
    </AuthShell>
  );
}
