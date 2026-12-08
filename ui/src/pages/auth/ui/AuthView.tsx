import { createSignal, Show } from "solid-js";
import type { Account } from "@/shared/api";
import { ApiError, api } from "@/shared/api";
import { t } from "@/shared/i18n";
import { getPasskey, passkeySupported } from "@/shared/lib/webauthn";
import BotAvatar from "@/shared/ui/BotAvatar";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import "./AuthView.css";

type Mode = "join" | "login" | "missing-invite";

interface AuthViewProps {
  mode: Mode;
  secret: string;
  deviceCode?: string | null;
  onAuthed: (account: Account) => void;
}

export default function AuthView(props: AuthViewProps) {
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [pending, setPending] = createSignal(false);
  const [error, setError] = createSignal<unknown>(null);
  // The password step leaves no session. Its one-time challenge opens the code
  // step in this same view; Back or an expired challenge returns to step one.
  const [challenge, setChallenge] = createSignal<string | null>(null);
  const [totp, setTotp] = createSignal("");
  const [codeError, setCodeError] = createSignal<string | null>(null);
  const [stepNote, setStepNote] = createSignal<string | null>(null);
  let nameInput: HTMLInputElement | undefined;

  const isJoin = () => props.mode === "join";
  const passkeyOffered = () => !isJoin() && !needsCode();
  const canUsePasskey = () => passkeyOffered() && passkeySupported();
  const needsCode = () => challenge() !== null;

  function restoreWorkspacePath(): void {
    // The prop's presence marks the device route, including its code-entry screen.
    if (props.deviceCode === undefined) {
      history.replaceState(null, "", "/");
    }
  }

  // A pending approval names itself above the form, so signing in from the
  // terminal's link says why the User is being asked and where they will land.
  const pendingDeviceCode = () => (props.deviceCode ?? "").trim();

  function backToPassword() {
    setChallenge(null);
    setTotp("");
    setCodeError(null);
    setError(null);
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (pending()) return;
    setError(null);
    setPending(true);
    try {
      let account: Account;
      if (needsCode()) {
        setCodeError(null);
        setStepNote(null);
        try {
          account = await api.loginChallenge(displayName().trim(), challenge() ?? "", totp());
        } catch (reason) {
          // The Space names a spent or expired challenge with its own code,
          // whichever words the answer carries.
          if (reason instanceof ApiError && reason.code === "challenge_expired") {
            backToPassword();
            setPassword("");
            setStepNote(t("auth.totp.timeout"));
            return;
          }
          setCodeError(codeMessageFor(reason));
          return;
        }
      } else {
        const result = isJoin()
          ? await api.join(props.secret, displayName().trim(), password())
          : await api.login(displayName().trim(), password());
        if ("mfa_required" in result) {
          setChallenge(result.challenge);
          setPassword("");
          setTotp("");
          return;
        }
        account = result;
      }
      restoreWorkspacePath();
      props.onAuthed(account);
    } catch (reason) {
      setError(reason);
    } finally {
      setPending(false);
    }
  }

  // A passkey proves the account without the password, and the Space answers
  // whether one belongs to the name before the browser asks for the
  // authenticator.
  async function signInWithPasskey() {
    if (pending()) return;
    // The Space identifies the Account by its display name, so the name is the
    // passkey's one prerequisite. Sending an empty one would only ask the Space
    // for a passkey that cannot exist.
    if (displayName().trim() === "") {
      nameInput?.focus();
      return;
    }
    setError(null);
    setStepNote(null);
    setPending(true);
    try {
      const started = await api.passkeyLoginStart(displayName().trim());
      const credential = await getPasskey(started.options);
      if (credential === null) return;
      const account = await api.passkeyLoginFinish(
        displayName().trim(),
        started.challenge,
        credential,
      );
      restoreWorkspacePath();
      props.onAuthed(account);
    } catch (reason) {
      if (reason instanceof ApiError && reason.code === "not_found") {
        setStepNote(t("auth.passkey.unavailable"));
        return;
      }
      if (reason instanceof DOMException && reason.name === "NotAllowedError") {
        setStepNote(t("auth.passkey.cancelled"));
        return;
      }
      // A passkey that earned nothing is named as one: the User typed no
      // password for this attempt.
      if (reason instanceof ApiError && reason.code === "unauthorized") {
        setStepNote(t("auth.passkey.refused"));
        return;
      }
      setError(reason);
    } finally {
      setPending(false);
    }
  }

  return (
    <div class="auth">
      {/* One single-line entry head across the page: the Brand is the way
          home, the language switch never wraps, and the form below is one
          centred 440px column. It is the page's first element so the phone's
          bar sits at the very top, above every decoration. */}
      <header class="auth__head">
        <Brand href="/" />
        <LocaleSwitch />
      </header>

      <div class="auth__main">
        {/* The reference fills the sign-in page's white ground with a few Bot
            pictures around the centred mark. They are decoration: no reader
            hears them, they hold no control, and they show on a phone only.
            Two fixed bands hold them inside the content below the head: the
            top band floats its pictures above the mark, and the bottom band
            drops its pictures below the form, so none can reach the form
            between them nor rise above the entry bar. */}
        <div class="auth__decor auth__decor--top" aria-hidden="true">
          <BotAvatar name="Dune" class="auth__shape auth__shape--1" />
          <BotAvatar name="Lark" class="auth__shape auth__shape--2" />
          <BotAvatar name="Nimbus" class="auth__shape auth__shape--3" />
        </div>
        <div class="auth__copy">
          <h1>{t("auth.headline")}</h1>
        </div>
        <ul class="auth__points">
          <li>
            <span class="auth__point-dot" />
            {t("auth.point.space")}
          </li>
          <li>
            <span class="auth__point-dot" />
            {t("auth.point.provider")}
          </li>
          <li>
            <span class="auth__point-dot" />
            {t("auth.point.computer")}
          </li>
        </ul>

        <section class="auth__card-wrap">
          <div class="auth__card">
            <div class="auth__card-head">
              <Show when={props.mode === "missing-invite"}>
                <h2>{t("auth.missing.title")}</h2>
              </Show>

              <Show when={props.mode !== "missing-invite"}>
                <h2>
                  {needsCode()
                    ? t("auth.totp.title")
                    : isJoin()
                      ? t("auth.join.title")
                      : t("auth.login.title")}
                </h2>
              </Show>
            </div>
            <Show when={props.mode === "missing-invite"}>
              <p class="muted auth__missing">
                {t("auth.missing.lead")} <code>neha serve</code> {t("auth.missing.mid")}{" "}
                <code>#</code>
                {t("auth.missing.tail")}
              </p>
            </Show>
            <Show when={props.mode !== "missing-invite"}>
              <p class="auth__hint">
                {needsCode()
                  ? t("auth.totp.hint")
                  : isJoin()
                    ? t("auth.join.hint")
                    : t("auth.login.hint")}
              </p>
              <Show when={pendingDeviceCode()}>
                {(banner) => (
                  <div class="banner auth__banner" role="status">
                    {t("device.signin.banner", { code: banner() })}
                  </div>
                )}
              </Show>

              <form class="form" onSubmit={submit}>
                <Show
                  when={needsCode()}
                  fallback={
                    <>
                      <label class="field">
                        <span class="field__label">{t("auth.name")}</span>
                        <input
                          class="input"
                          name="display_name"
                          autocomplete="username"
                          maxlength={64}
                          required
                          ref={nameInput}
                          value={displayName()}
                          onInput={(event) => setDisplayName(event.currentTarget.value)}
                        />
                      </label>
                      <label class="field">
                        <span class="field__label">{t("auth.password")}</span>
                        <input
                          class="input"
                          name="password"
                          type="password"
                          autocomplete={isJoin() ? "new-password" : "current-password"}
                          required
                          value={password()}
                          onInput={(event) => setPassword(event.currentTarget.value)}
                        />
                        {/* A rule for creating a password says nothing to a User
                          who is signing in with the one they already have. */}
                        <Show when={isJoin()}>
                          <span class="field__hint">{t("auth.password.hint")}</span>
                        </Show>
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
                      autofocus
                      value={totp()}
                      onInput={(event) => {
                        setTotp(event.currentTarget.value);
                        setCodeError(null);
                      }}
                    />
                    <Show when={codeError()}>
                      {(message) => (
                        <span class="form__error" role="alert">
                          {message()}
                        </span>
                      )}
                    </Show>
                  </label>
                </Show>

                <Show when={stepNote()}>{(note) => <p class="field__hint">{note()}</p>}</Show>
                <Show when={!needsCode() && error()}>
                  {(reason) => (
                    <p class="form__error" role="alert">
                      {messageFor(reason())}
                    </p>
                  )}
                </Show>

                <button class="btn btn--primary btn--wide" type="submit" disabled={pending()}>
                  {pending()
                    ? t("auth.working")
                    : needsCode()
                      ? t("auth.totp.action")
                      : isJoin()
                        ? t("auth.join.action")
                        : t("auth.login.action")}
                </button>
                <Show when={needsCode()}>
                  <button
                    class="link-btn"
                    type="button"
                    disabled={pending()}
                    onClick={backToPassword}
                  >
                    {t("auth.totp.back")}
                  </button>
                </Show>
                <Show when={passkeyOffered()}>
                  <Show
                    when={passkeySupported()}
                    fallback={
                      <p class="field__hint auth__passkey-note">
                        {t("settings.account.passkeys.unsupported")}
                      </p>
                    }
                  >
                    <button
                      class="link-btn"
                      type="button"
                      disabled={pending()}
                      onClick={signInWithPasskey}
                    >
                      {t("auth.passkey.action")}
                    </button>
                  </Show>
                </Show>
              </form>
            </Show>

            <p class="auth__fine">{t("auth.fine")}</p>
          </div>
        </section>

        <div class="auth__decor auth__decor--bottom" aria-hidden="true">
          <BotAvatar name="Halo" class="auth__shape auth__shape--4" />
          <BotAvatar name="Kai" class="auth__shape auth__shape--5" />
          <BotAvatar name="Echo" class="auth__shape auth__shape--6" />
        </div>
      </div>
    </div>
  );
}

function messageFor(reason: unknown): string {
  if (reason instanceof ApiError) {
    if (reason.code === "not_found") return t("error.invitation");
    if (reason.code === "unauthorized") return t("error.credentials");
    if (reason.code === "rate_limited") return t("error.rate");
    if (reason.code === "conflict") return t("error.conflict");
    if (reason.code === "invalid_argument" && /password/i.test(reason.message)) {
      return t("error.password");
    }
    if (reason.code === "invalid_argument") return t("error.invalid");
    return t("error.generic");
  }
  if (reason instanceof TypeError) return t("error.unreachable");
  return t("error.generic");
}

function codeMessageFor(reason: unknown): string {
  if (
    reason instanceof ApiError &&
    reason.code === "unauthorized" &&
    reason.message === "invalid credentials"
  ) {
    return t("auth.totp.invalid");
  }
  return messageFor(reason);
}
