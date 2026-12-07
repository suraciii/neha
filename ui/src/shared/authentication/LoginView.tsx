import { createMemo, createSignal, Show } from "solid-js";
import { ApiError, api, type DeploymentConfig, type HostAccount } from "@/shared/api";
import { t } from "@/shared/i18n";
import { getPasskey, passkeySupported } from "@/shared/lib/webauthn";
import AlternateSpaceNameForm from "./AlternateSpaceNameForm";
import AuthShell from "./AuthShell";
import { clearFragment, entryError, identifierLabel, openAnswer, safeReturnTo } from "./model";

export interface LoginViewProps {
  config: DeploymentConfig | null;
  returnTo?: string;
  deviceCode?: string | null;
  invitationToken?: string;
  clearFragmentOnSubmit?: boolean;
  onAuthed?: (account: HostAccount) => void | Promise<void>;
}

export default function LoginView(props: LoginViewProps) {
  const [identifier, setIdentifier] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [challenge, setChallenge] = createSignal<string | null>(null);
  const [totp, setTotp] = createSignal("");
  const [pending, setPending] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [note, setNote] = createSignal<string | null>(null);
  const [nameTakenAccount, setNameTakenAccount] = createSignal<HostAccount | null>(null);
  const browserPasskey = createMemo(passkeySupported);
  const needsCode = () => challenge() !== null;
  const canUsePasskey = () =>
    props.config?.passkey_enabled === true && !needsCode() && browserPasskey();
  const passkeyUnavailable = () =>
    props.config?.passkey_enabled === true && !needsCode() && !browserPasskey();

  function restoreReturn() {
    const target = safeReturnTo(props.returnTo ?? "");
    if (target !== "") window.history.replaceState(null, "", target);
  }

  async function finish(account: HostAccount) {
    setPassword("");
    setTotp("");
    restoreReturn();
    if (props.invitationToken) {
      clearFragment();
      try {
        const answer = await api.acceptSpaceInvitation(props.invitationToken);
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
    await props.onAuthed?.(account);
  }

  function backToPassword() {
    setChallenge(null);
    setTotp("");
    setError(null);
    setNote(null);
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (pending()) return;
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
        setError(entryError(reason, "login"));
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
      setError(entryError(reason, "login"));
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
        setError(entryError(reason, "login"));
      }
    } finally {
      setPending(false);
    }
  }

  return (
    <AuthShell
      title={
        nameTakenAccount()
          ? t("auth.spaceInvite.nameTakenTitle")
          : needsCode()
            ? t("auth.totp.title")
            : t("auth.login.title")
      }
      hint={
        nameTakenAccount()
          ? t("auth.spaceInvite.nameTakenHint", {
              account: nameTakenAccount()?.email ?? nameTakenAccount()?.username ?? "",
            })
          : needsCode()
            ? t("auth.totp.hint")
            : t("auth.login.hint")
      }
    >
      <Show when={props.deviceCode}>
        {(code) => (
          <div class="banner auth__banner" role="status">
            {t("device.signin.banner", { code: code() })}
          </div>
        )}
      </Show>
      <Show
        when={nameTakenAccount()}
        fallback={
          <>
            <form
              class="form"
              aria-busy={pending() ? "true" : "false"}
              onSubmit={(event) => void submit(event)}
            >
              <Show
                when={needsCode()}
                fallback={
                  <>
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
                        onInput={(event) => setIdentifier(event.currentTarget.value)}
                      />
                    </label>
                    <label class="field">
                      <span class="field__label">{t("auth.password")}</span>
                      <input
                        class="input"
                        name="password"
                        type="password"
                        autocomplete="current-password"
                        required
                        disabled={pending()}
                        value={password()}
                        onInput={(event) => setPassword(event.currentTarget.value)}
                      />
                    </label>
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
              <button class="btn btn--primary btn--wide" type="submit" disabled={pending()}>
                {pending()
                  ? t("auth.working")
                  : needsCode()
                    ? t("auth.totp.action")
                    : t("auth.login.action")}
              </button>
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
                  <button
                    class="link-btn"
                    type="button"
                    disabled={pending()}
                    onClick={() => void resend()}
                  >
                    {t("auth.totp.resend")}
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
                  {t("auth.passkey.browserUnavailable")}
                </p>
              </Show>
            </form>
            <Show
              when={props.config?.require_email === true && props.config.email_delivery === true}
            >
              <a class="auth__link" href="/reset">
                {t("host.login.forgot")}
              </a>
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
