//! The password reset route.

import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import { call } from "../model/hostApi";

export interface ResetViewProps {
  email: string;
  setEmail: (value: string) => void;
  code: string;
  setCode: (value: string) => void;
  newPassword: string;
  setNewPassword: (value: string) => void;
  confirmPassword: string;
  setConfirmPassword: (value: string) => void;
  codeSent: boolean;
  setCodeSent: (value: boolean) => void;
  done: boolean;
  setDone: (value: boolean) => void;
  sending: boolean;
  setSending: (value: boolean) => void;
  refs: {
    code?: HTMLInputElement;
    confirm?: HTMLInputElement;
    back?: HTMLAnchorElement;
  };
  busy: () => boolean;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  setError: (message: string | null) => void;
  setNotice: (message: string | null) => void;
}

export default function ResetView(props: ResetViewProps) {
  function updateEmail(value: string) {
    props.setEmail(value);
    props.setCode("");
    props.setNewPassword("");
    props.setConfirmPassword("");
    props.setCodeSent(false);
    props.setDone(false);
    props.setError(null);
    props.setNotice(null);
  }

  function requestReset(event: SubmitEvent) {
    event.preventDefault();
    void props.withBusy(async () => {
      props.setSending(true);
      try {
        const address = props.email.trim();
        await call("POST", "/api/host/password/request", { email: address });
        props.setCode("");
        props.setNewPassword("");
        props.setConfirmPassword("");
        props.setCodeSent(true);
        props.setDone(false);
        props.setNotice(t("host.reset.sent"));
        queueMicrotask(() => props.refs.code?.focus());
      } finally {
        props.setSending(false);
      }
    });
  }

  function resetPassword(event: SubmitEvent) {
    event.preventDefault();
    if (props.newPassword !== props.confirmPassword) {
      props.setNotice(null);
      props.setError(t("host.reset.password_mismatch"));
      props.refs.confirm?.focus();
      return;
    }
    void props.withBusy(async () => {
      await call("POST", "/api/host/password/reset", {
        email: props.email.trim(),
        code: props.code.trim(),
        password: props.newPassword,
      });
      props.setEmail("");
      props.setCode("");
      props.setNewPassword("");
      props.setConfirmPassword("");
      props.setCodeSent(false);
      props.setDone(true);
      queueMicrotask(() => props.refs.back?.focus());
    });
  }

  return (
    <Show
      when={props.done}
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
                  value={props.email}
                  onInput={(event) => updateEmail(event.currentTarget.value)}
                  autocomplete="email"
                  disabled={props.busy()}
                  required
                />
              </label>
              <button
                class="btn btn--quiet host__send-code"
                type="submit"
                disabled={props.busy()}
                aria-controls={props.codeSent ? "host-reset-code" : undefined}
              >
                {props.sending
                  ? t("host.reset.sending_code")
                  : props.codeSent
                    ? t("host.reset.resend_code")
                    : t("host.reset.send_code")}
              </button>
            </div>
          </form>
          <Show when={props.codeSent}>
            <form onSubmit={resetPassword} aria-busy={props.busy() ? "true" : "false"}>
              <label class="field" for="host-reset-code">
                <span class="field__label">{t("host.reset.code")}</span>
                <input
                  id="host-reset-code"
                  ref={(element) => {
                    props.refs.code = element;
                  }}
                  class="input host__code"
                  type="text"
                  inputmode="numeric"
                  pattern="[0-9]{6}"
                  maxlength={6}
                  value={props.code}
                  onInput={(event) => props.setCode(event.currentTarget.value)}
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
                  value={props.newPassword}
                  onInput={(event) => props.setNewPassword(event.currentTarget.value)}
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
                    props.refs.confirm = element;
                  }}
                  class="input"
                  type="password"
                  value={props.confirmPassword}
                  onInput={(event) => props.setConfirmPassword(event.currentTarget.value)}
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
          {/* A refused reset must not trap the reader on this route: the way
              back to the sign-in card stays one quiet link. */}
          <a class="host__forgot" href="/">
            {t("host.reset.back")}
          </a>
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
            props.refs.back = element;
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
