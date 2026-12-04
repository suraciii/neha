//! The password reset route.

import { createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { call } from "../model/hostApi";

export interface ResetViewProps {
  busy: () => boolean;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  setError: (message: string | null) => void;
  setNotice: (message: string | null) => void;
}

export default function ResetView(props: ResetViewProps) {
  const [resetEmail, setResetEmail] = createSignal("");
  const [resetCode, setResetCode] = createSignal("");
  const [resetNewPassword, setResetNewPassword] = createSignal("");
  const [resetConfirmPassword, setResetConfirmPassword] = createSignal("");
  const [resetCodeSent, setResetCodeSent] = createSignal(false);
  const [resetDone, setResetDone] = createSignal(false);
  const [sending, setSending] = createSignal(false);
  let resetCodeInput: HTMLInputElement | undefined;
  let resetConfirmInput: HTMLInputElement | undefined;
  let resetBackLink: HTMLAnchorElement | undefined;

  function updateResetEmail(value: string) {
    setResetEmail(value);
    setResetCode("");
    setResetNewPassword("");
    setResetConfirmPassword("");
    setResetCodeSent(false);
    setResetDone(false);
    props.setError(null);
    props.setNotice(null);
  }

  function requestReset(event: SubmitEvent) {
    event.preventDefault();
    void props.withBusy(async () => {
      setSending(true);
      try {
        const address = resetEmail().trim();
        await call("POST", "/api/host/password/request", { email: address });
        setResetCode("");
        setResetNewPassword("");
        setResetConfirmPassword("");
        setResetCodeSent(true);
        setResetDone(false);
        props.setNotice(t("host.reset.sent"));
        queueMicrotask(() => resetCodeInput?.focus());
      } finally {
        setSending(false);
      }
    });
  }

  function resetPassword(event: SubmitEvent) {
    event.preventDefault();
    if (resetNewPassword() !== resetConfirmPassword()) {
      props.setNotice(null);
      props.setError(t("host.reset.password_mismatch"));
      resetConfirmInput?.focus();
      return;
    }
    void props.withBusy(async () => {
      await call("POST", "/api/host/password/reset", {
        email: resetEmail().trim(),
        code: resetCode().trim(),
        password: resetNewPassword(),
      });
      setResetEmail("");
      setResetCode("");
      setResetNewPassword("");
      setResetConfirmPassword("");
      setResetCodeSent(false);
      setResetDone(true);
      queueMicrotask(() => resetBackLink?.focus());
    });
  }

  return (
    <Show
      when={resetDone()}
      fallback={
        <section class="host__card host__reset">
          <h1>{t("host.reset.title")}</h1>
          <p class="host__muted">{t("host.reset.hint")}</p>
          <form onSubmit={requestReset} aria-busy={props.busy() ? "true" : "false"}>
            <div class="host__email-field">
              <label class="field">
                <span class="field__label">{t("host.email")}</span>
                <input
                  class="input"
                  type="email"
                  value={resetEmail()}
                  onInput={(event) => updateResetEmail(event.currentTarget.value)}
                  autocomplete="email"
                  disabled={props.busy()}
                  required
                />
              </label>
              <button
                class="btn btn--quiet host__send-code"
                type="submit"
                disabled={props.busy()}
                aria-controls={resetCodeSent() ? "host-reset-code" : undefined}
              >
                {sending()
                  ? t("host.reset.sending_code")
                  : resetCodeSent()
                    ? t("host.reset.resend_code")
                    : t("host.reset.send_code")}
              </button>
            </div>
          </form>
          <Show when={resetCodeSent()}>
            <form onSubmit={resetPassword} aria-busy={props.busy() ? "true" : "false"}>
              <label class="field" for="host-reset-code">
                <span class="field__label">{t("host.reset.code")}</span>
                <input
                  id="host-reset-code"
                  ref={(element) => {
                    resetCodeInput = element;
                  }}
                  class="input host__code"
                  type="text"
                  inputmode="numeric"
                  pattern="[0-9]{6}"
                  maxlength={6}
                  value={resetCode()}
                  onInput={(event) => setResetCode(event.currentTarget.value)}
                  autocomplete="one-time-code"
                  aria-describedby="host-reset-code-hint"
                  disabled={props.busy()}
                  required
                />
                <span id="host-reset-code-hint" class="field__hint">
                  {t("host.reset.code_hint")}
                </span>
              </label>
              <label class="field">
                <span class="field__label">{t("host.reset.new_password")}</span>
                <input
                  class="input"
                  type="password"
                  value={resetNewPassword()}
                  onInput={(event) => setResetNewPassword(event.currentTarget.value)}
                  autocomplete="new-password"
                  minlength={8}
                  disabled={props.busy()}
                  required
                />
              </label>
              <label class="field">
                <span class="field__label">{t("host.reset.confirm_password")}</span>
                <input
                  ref={(element) => {
                    resetConfirmInput = element;
                  }}
                  class="input"
                  type="password"
                  value={resetConfirmPassword()}
                  onInput={(event) => setResetConfirmPassword(event.currentTarget.value)}
                  autocomplete="new-password"
                  minlength={8}
                  disabled={props.busy()}
                  required
                />
              </label>
              <button class="btn btn--primary" type="submit" disabled={props.busy()}>
                {props.busy() ? t("host.reset.resetting") : t("host.reset.action")}
              </button>
            </form>
          </Show>
        </section>
      }
    >
      <section class="host__card host__reset">
        <h1>{t("host.reset.title")}</h1>
        <p class="host__notice" role="status">
          {t("host.reset.done")}
        </p>
        <a
          ref={(element) => {
            resetBackLink = element;
          }}
          class="btn btn--primary"
          href="/"
        >
          {t("host.reset.back")}
        </a>
      </section>
    </Show>
  );
}
