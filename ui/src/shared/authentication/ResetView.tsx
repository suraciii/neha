import { createSignal, Show } from "solid-js";
import type { DeploymentConfig } from "@/shared/api";
import { api } from "@/shared/http";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import PasswordInput from "@/shared/ui/PasswordInput";
import AuthShell from "./AuthShell";
import { authHomeHref, entryError, normalizeCode } from "./model";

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
    <AuthShell
      title={t("auth.reset.title")}
      hint={t("auth.reset.hint")}
      homeHref={authHomeHref(props.config)}
    >
      <Show
        when={available()}
        fallback={
          <Banner
            tone="info"
            action={
              <Button variant="quiet" href="/login">
                {t("auth.reset.back")}
              </Button>
            }
          >
            {passwordLogin() ? t("auth.reset.unavailable") : t("auth.reset.passwordLoginDisabled")}
          </Banner>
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
                <Field label={t("auth.identifier.email")}>
                  <Input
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
                </Field>
                <Button variant="quiet" type="submit" disabled={pending()}>
                  {pending()
                    ? t("auth.working")
                    : sent()
                      ? t("auth.verification.resend")
                      : t("auth.verification.send")}
                </Button>
                <Show when={error() && !sent()}>
                  {(message) => <Banner tone="error">{message()}</Banner>}
                </Show>
              </form>
              <Show when={sent()}>
                <Banner tone="info">{t("auth.reset.sent")}</Banner>
                <form
                  class="form"
                  aria-busy={pending() ? "true" : "false"}
                  onSubmit={(event) => void reset(event)}
                >
                  <Field label={t("auth.verification.code")}>
                    <Input
                      class="mono"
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
                  </Field>
                  <Field label={t("auth.reset.newPassword")}>
                    <PasswordInput
                      name="new_password"
                      autocomplete="new-password"
                      minlength={8}
                      required
                      disabled={pending()}
                      value={password()}
                      onInput={(event) => setPassword(event.currentTarget.value)}
                      showLabel={t("common.showSecret")}
                      hideLabel={t("common.hideSecret")}
                    />
                  </Field>
                  <Field label={t("auth.reset.confirmPassword")}>
                    <PasswordInput
                      name="confirm_password"
                      autocomplete="new-password"
                      minlength={8}
                      required
                      disabled={pending()}
                      value={again()}
                      onInput={(event) => setAgain(event.currentTarget.value)}
                      showLabel={t("common.showSecret")}
                      hideLabel={t("common.hideSecret")}
                    />
                  </Field>
                  <Show when={error()}>
                    {(message) => <Banner tone="error">{message()}</Banner>}
                  </Show>
                  <Button variant="primary" wide type="submit" disabled={pending()}>
                    {pending() ? t("auth.working") : t("auth.reset.action")}
                  </Button>
                </form>
              </Show>
            </>
          }
        >
          <Banner tone="success">{t("auth.reset.done")}</Banner>
          <Button variant="primary" wide href="/login">
            {t("auth.reset.back")}
          </Button>
        </Show>
      </Show>
    </AuthShell>
  );
}
