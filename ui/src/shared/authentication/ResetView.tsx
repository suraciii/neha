import { createSignal, Show } from "solid-js";
import { api, type DeploymentConfig } from "@/shared/api";
import { t } from "@/shared/i18n";
import AuthShell from "./AuthShell";
import { entryError, normalizeCode } from "./model";

export default function ResetView(props: { config: DeploymentConfig | null }) {
  const [email, setEmail] = createSignal("");
  const [code, setCode] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [again, setAgain] = createSignal("");
  const [sent, setSent] = createSignal(false);
  const [done, setDone] = createSignal(false);
  const [pending, setPending] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  // A Deployment that turned password sign-in off has no password to reset:
  // an email code would only lead to a form that cannot be used.
  const passwordLogin = () => props.config?.password_login !== false;
  const available = () =>
    props.config?.require_email === true && props.config.email_delivery === true && passwordLogin();

  async function request(event: SubmitEvent) {
    event.preventDefault();
    if (pending()) return;
    setPending(true);
    setError(null);
    try {
      await api.requestPasswordReset(email().trim());
      setSent(true);
    } catch (reason) {
      setError(entryError(reason, "reset", props.config?.require_email));
    } finally {
      setPending(false);
    }
  }

  async function reset(event: SubmitEvent) {
    event.preventDefault();
    if (pending()) return;
    if (password() !== again()) {
      setError(t("auth.reset.mismatch"));
      return;
    }
    setPending(true);
    setError(null);
    try {
      await api.resetPassword(email().trim(), code(), password());
      setPassword("");
      setAgain("");
      setCode("");
      setDone(true);
    } catch (reason) {
      setError(entryError(reason, "reset", props.config?.require_email));
    } finally {
      setPending(false);
    }
  }

  return (
    <AuthShell title={t("auth.reset.title")} hint={t("auth.reset.hint")}>
      <Show
        when={available()}
        fallback={
          <div class="auth__error" role="status">
            <p>
              {passwordLogin()
                ? t("auth.reset.unavailable")
                : t("auth.reset.passwordLoginDisabled")}
            </p>
            <a class="btn btn--quiet" href="/login">
              {t("auth.reset.back")}
            </a>
          </div>
        }
      >
        <Show
          when={done()}
          fallback={
            <>
              <form
                class="form"
                aria-busy={pending() ? "true" : "false"}
                onSubmit={(event) => void request(event)}
              >
                <label class="field">
                  <span class="field__label">{t("auth.identifier.email")}</span>
                  <input
                    class="input"
                    name="email"
                    type="email"
                    autocomplete="email"
                    required
                    disabled={pending()}
                    value={email()}
                    onInput={(event) => {
                      setEmail(event.currentTarget.value);
                      setSent(false);
                      setError(null);
                    }}
                  />
                </label>
                <button class="btn btn--quiet" type="submit" disabled={pending()}>
                  {pending()
                    ? t("auth.working")
                    : sent()
                      ? t("auth.verification.resend")
                      : t("auth.verification.send")}
                </button>
                <Show when={error() && !sent()}>
                  {(message) => (
                    <p class="form__error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </form>
              <Show when={sent()}>
                <p class="auth__status" role="status">
                  {t("auth.reset.sent")}
                </p>
                <form
                  class="form"
                  aria-busy={pending() ? "true" : "false"}
                  onSubmit={(event) => void reset(event)}
                >
                  <label class="field">
                    <span class="field__label">{t("auth.verification.code")}</span>
                    <input
                      class="input mono"
                      name="code"
                      inputmode="numeric"
                      autocomplete="one-time-code"
                      pattern="[0-9]{6}"
                      maxlength={6}
                      required
                      disabled={pending()}
                      value={code()}
                      onInput={(event) => setCode(normalizeCode(event.currentTarget.value))}
                    />
                  </label>
                  <label class="field">
                    <span class="field__label">{t("auth.reset.newPassword")}</span>
                    <input
                      class="input"
                      name="new_password"
                      type="password"
                      autocomplete="new-password"
                      minlength={8}
                      required
                      disabled={pending()}
                      value={password()}
                      onInput={(event) => setPassword(event.currentTarget.value)}
                    />
                  </label>
                  <label class="field">
                    <span class="field__label">{t("auth.reset.confirmPassword")}</span>
                    <input
                      class="input"
                      name="confirm_password"
                      type="password"
                      autocomplete="new-password"
                      minlength={8}
                      required
                      disabled={pending()}
                      value={again()}
                      onInput={(event) => setAgain(event.currentTarget.value)}
                    />
                  </label>
                  <Show when={error()}>
                    {(message) => (
                      <p class="form__error" role="alert">
                        {message()}
                      </p>
                    )}
                  </Show>
                  <button class="btn btn--primary btn--wide" type="submit" disabled={pending()}>
                    {pending() ? t("auth.working") : t("auth.reset.action")}
                  </button>
                </form>
              </Show>
            </>
          }
        >
          <p class="auth__status" role="status">
            {t("auth.reset.done")}
          </p>
          <a class="btn btn--primary btn--wide" href="/login">
            {t("auth.reset.back")}
          </a>
        </Show>
      </Show>
    </AuthShell>
  );
}
