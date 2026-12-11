//! The Host App's invitation join route.

import { createEffect, createSignal, Show } from "solid-js";
import type { ExternalProviderView } from "@/shared/api";
import {
  clearOAuthError,
  createResendCooldown,
  ExternalProviders,
  oauthErrorCode,
  oauthErrorText,
} from "@/shared/authentication";
import { t } from "@/shared/i18n";

export interface JoinViewProps {
  inviteToken: string;
  inviteLogin: boolean;
  login: (event: SubmitEvent) => void;
  setEmail: (value: string) => void;
  account: { email: string | null; display_name?: string; space_quota?: number } | null;
  config: {
    email_verification?: boolean;
    password_login?: boolean;
    external_providers?: ExternalProviderView[];
  } | null;
  busy: boolean;
  email: string;
  displayName: string;
  password: string;
  inviteCode: string;
  inviteCodeSent: boolean;
  inviteQuota: number | null;
  inviteQuotaTarget: number | null;
  inviteQuotaEnough: boolean;
  inviteQuotaFailed: boolean;
  sendingCode: "invite" | "reset" | "space" | null;
  setDisplayName: (value: string) => void;
  setPassword: (value: string) => void;
  setInviteCode: (value: string) => void;
  setCodeInput: (element: HTMLInputElement) => void;
  updateInviteEmail: (value: string) => void;
  sendInviteCode: () => Promise<boolean>;
  acceptInvitation: (event: SubmitEvent) => void;
  redeemInvitation: (event: SubmitEvent) => void;
  switchInviteMode: (login: boolean) => void;
}

export default function JoinView(props: JoinViewProps) {
  const cooldown = createResendCooldown(60);
  // A Deployment that turned password sign-in off admits this invitation only
  // through the identity providers it configured.
  const passwordLogin = () => props.config?.password_login !== false;
  // The callback returns to this page when a provider sign-in failed; show the
  // reason once, then drop it from the address bar so a reload stays quiet.
  const initialOAuthError = oauthErrorCode();
  const [oauthError] = createSignal(initialOAuthError);
  if (initialOAuthError !== null) clearOAuthError();
  // A new address is a new invitation, so it starts its own wait.
  createEffect(
    () => props.email,
    () => cooldown.reset(),
  );

  async function sendCode() {
    if (await props.sendInviteCode()) cooldown.start();
  }

  // Append the wait to the button's own words so both labels keep their
  // translated wording and only the seconds change.
  const sendCodeLabel = () => {
    if (props.sendingCode === "invite") return t("host.join.sending_code");
    const label = props.inviteCodeSent ? t("host.join.resend_code") : t("host.join.send_code");
    return cooldown.active() ? `${label} (${cooldown.remaining()}s)` : label;
  };

  return (
    <Show
      when={props.inviteToken}
      fallback={
        <section class="host__card">
          <h1>{t("host.join.title")}</h1>
          <Show when={oauthError()}>
            {(code) => (
              <p class="host__error" role="alert">
                {oauthErrorText(code())}
              </p>
            )}
          </Show>
          <p class="host__muted">{t("host.join.missing")}</p>
          <a class="btn btn--quiet" href="/">
            {t("host.join.back")}
          </a>
        </section>
      }
    >
      <section class="host__card host__join">
        <h1>{props.account ? t("host.join.title") : t("host.join.redeem_title")}</h1>
        <p class="host__muted">
          {props.account ? t("host.join.hint") : t("host.join.redeem_hint")}
        </p>
        <Show when={oauthError()}>
          {(code) => (
            <p class="host__error" role="alert">
              {oauthErrorText(code())}
            </p>
          )}
        </Show>
        <Show
          when={props.account}
          fallback={
            <Show
              when={!props.inviteLogin}
              fallback={
                <>
                  <Show
                    when={passwordLogin()}
                    fallback={<p class="host__muted">{t("host.join.external_hint")}</p>}
                  >
                    <p class="host__muted">{t("host.join.login_hint")}</p>
                    <form onSubmit={props.login} aria-busy={props.busy ? "true" : "false"}>
                      <label class="field">
                        <span class="field__label">{t("host.email")}</span>
                        <input
                          class="input"
                          type="email"
                          value={props.email}
                          onInput={(event) => props.setEmail(event.currentTarget.value)}
                          autocomplete="email"
                          required
                        />
                      </label>
                      <label class="field">
                        <span class="field__label">{t("host.password")}</span>
                        <input
                          class="input"
                          type="password"
                          value={props.password}
                          onInput={(event) => props.setPassword(event.currentTarget.value)}
                          autocomplete="current-password"
                          required
                        />
                      </label>
                      <button class="btn btn--primary" type="submit" disabled={props.busy}>
                        {props.busy ? t("host.working") : t("host.login.action")}
                      </button>
                    </form>
                  </Show>
                  <Show when={passwordLogin()}>
                    <div class="host__join-switch">
                      <button
                        class="btn btn--quiet"
                        type="button"
                        onClick={() => props.switchInviteMode(false)}
                        disabled={props.busy}
                      >
                        {t("host.join.create")}
                      </button>
                    </div>
                  </Show>
                </>
              }
            >
              <Show
                when={passwordLogin()}
                fallback={<p class="host__muted">{t("host.join.external_hint")}</p>}
              >
                <form onSubmit={props.redeemInvitation} aria-busy={props.busy ? "true" : "false"}>
                  <div class="host__email-field">
                    <label class="field">
                      <span class="field__label">{t("host.email")}</span>
                      <input
                        class="input"
                        type="email"
                        value={props.email}
                        onInput={(event) => props.updateInviteEmail(event.currentTarget.value)}
                        autocomplete="email"
                        disabled={props.busy}
                        required
                      />
                    </label>
                    <Show when={props.config?.email_verification === true}>
                      <button
                        class="btn btn--quiet host__send-code"
                        type="button"
                        onClick={() => void sendCode()}
                        disabled={props.busy || cooldown.active()}
                        aria-controls={props.inviteCodeSent ? "host-invite-code" : undefined}
                      >
                        {sendCodeLabel()}
                      </button>
                    </Show>
                  </div>
                  <Show when={props.config?.email_verification === true && props.inviteCodeSent}>
                    <label class="field" for="host-invite-code">
                      <span class="field__label">{t("host.join.code")}</span>
                      <input
                        id="host-invite-code"
                        ref={(element) => {
                          props.setCodeInput(element);
                        }}
                        class="input host__code"
                        type="text"
                        inputmode="numeric"
                        pattern="[0-9]{6}"
                        maxlength={6}
                        value={props.inviteCode}
                        onInput={(event) =>
                          props.setInviteCode(
                            event.currentTarget.value.replace(/\D/g, "").slice(0, 6),
                          )
                        }
                        autocomplete="one-time-code"
                        aria-describedby="host-invite-code-hint"
                        disabled={props.busy}
                        required
                      />
                      <span id="host-invite-code-hint" class="field__hint">
                        {t("host.join.code_hint")}
                      </span>
                    </label>
                  </Show>
                  <label class="field">
                    <span class="field__label">{t("host.display_name")}</span>
                    <input
                      class="input"
                      value={props.displayName}
                      onInput={(event) => props.setDisplayName(event.currentTarget.value)}
                      autocomplete="name"
                      disabled={props.busy}
                      required
                    />
                  </label>
                  <label class="field">
                    <span class="field__label">{t("host.password")}</span>
                    <input
                      class="input"
                      type="password"
                      value={props.password}
                      onInput={(event) => props.setPassword(event.currentTarget.value)}
                      autocomplete="new-password"
                      minlength={8}
                      disabled={props.busy}
                      required
                    />
                  </label>
                  <button
                    class="btn btn--primary"
                    type="submit"
                    disabled={
                      props.busy ||
                      (props.config?.email_verification === true && !props.inviteCodeSent)
                    }
                  >
                    {props.busy ? t("host.join.creating") : t("host.join.create")}
                  </button>
                </form>
                <div class="host__join-switch">
                  <button
                    class="btn btn--quiet"
                    type="button"
                    onClick={() => props.switchInviteMode(true)}
                    disabled={props.busy}
                  >
                    {t("host.join.login_switch")}
                  </button>
                </div>
              </Show>
              <ExternalProviders
                providers={props.config?.external_providers ?? []}
                invite={props.inviteToken}
                disabled={props.busy}
              />
            </Show>
          }
        >
          <form onSubmit={props.acceptInvitation} aria-busy={props.busy ? "true" : "false"}>
            <p class="host__join-account">
              {t("host.join.current", { email: props.account?.email ?? "" })}
            </p>
            <Show when={props.inviteQuota !== null}>
              <p class="host__join-account" role="status">
                {t("host.join.quota_preview", {
                  current: props.account?.space_quota ?? 0,
                  max: props.inviteQuotaTarget ?? 0,
                })}
              </p>
            </Show>
            <Show when={props.inviteQuotaFailed}>
              <p class="host__error" role="alert">
                {t("host.error.generic")}
              </p>
            </Show>
            <Show when={props.inviteQuotaEnough}>
              <p class="host__notice" role="status">
                {t("host.join.already_enough")}
              </p>
            </Show>
            <Show when={!props.inviteQuotaEnough}>
              <button class="btn btn--primary" type="submit" disabled={props.busy}>
                {props.busy ? t("host.join.accepting") : t("host.join.accept")}
              </button>
            </Show>
          </form>
        </Show>
      </section>
    </Show>
  );
}
