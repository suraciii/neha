//! The Console's invitation join route.

import { createEffect, createSignal, Show } from "solid-js";
import type { ExternalProviderView } from "@/shared/api";
import {
  authHomeHref,
  clearOAuthError,
  createResendCooldown,
  ExternalProviders,
  InAppBrowserNotice,
  oauthErrorCode,
  oauthErrorText,
} from "@/shared/authentication";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import PasswordInput from "@/shared/ui/PasswordInput";

export interface JoinViewProps {
  inviteToken: string;
  account: {
    email: string | null;
    username?: string | null;
    display_name?: string;
    space_quota?: number;
  } | null;
  config: {
    address_mode?: string;
    require_email?: boolean;
    email_delivery?: boolean;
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
  inviteLookupStatus?: "idle" | "loading" | "ready" | "invalid" | "error";
  inviteQuotaTarget: number | null;
  inviteQuotaEnough: boolean;
  inviteQuotaFailed: boolean;
  retryInviteLookup?: () => void;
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
  const requireEmail = () => props.config?.require_email !== false;
  const emailCodeRequired = () => requireEmail() && props.config?.email_delivery === true;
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
    if (props.sendingCode === "invite") return t("console.join.sending_code");
    const label = props.inviteCodeSent
      ? t("console.join.resend_code")
      : t("console.join.send_code");
    return cooldown.active() ? `${label} (${cooldown.remaining()}s)` : label;
  };

  const backHref = () => authHomeHref(props.config);

  return (
    <Show
      when={props.inviteToken}
      fallback={
        <section class="host__card">
          <h1>{t("console.join.title")}</h1>
          <Show when={oauthError()}>
            {(code) => (
              <Banner tone="error" class="host__error">
                {oauthErrorText(code(), props.config?.email_delivery)}
              </Banner>
            )}
          </Show>
          <p class="host__muted">{t("console.join.missing")}</p>
          <Button variant="quiet" href={backHref()}>
            {t("console.join.back")}
          </Button>
        </section>
      }
    >
      <section class="host__card host__join">
        <h1>{t("console.join.title")}</h1>
        <p class="host__muted">
          {props.account ? t("console.join.hint") : t("console.join.redeem_hint")}
        </p>
        <InAppBrowserNotice />
        <Show when={oauthError()}>
          {(code) => (
            <Banner tone="error" class="host__error">
              {oauthErrorText(code(), props.config?.email_delivery)}
            </Banner>
          )}
        </Show>
        <Show when={props.inviteLookupStatus === "loading"}>
          <Banner tone="info">{t("console.join.lookup_loading")}</Banner>
        </Show>
        <Show when={props.inviteLookupStatus === "invalid"}>
          <Banner
            tone="error"
            class="host__error"
            action={
              <Button variant="quiet" href={backHref()}>
                {t("console.join.back")}
              </Button>
            }
          >
            {t("console.join.invalid")}
          </Banner>
        </Show>
        <Show when={props.inviteLookupStatus === "error" && !props.account}>
          <Banner
            tone="error"
            class="host__error"
            action={
              <Show when={props.retryInviteLookup}>
                {(retry) => (
                  <Button variant="quiet" type="button" onClick={() => retry()()}>
                    {t("console.join.lookup_retry")}
                  </Button>
                )}
              </Show>
            }
          >
            {t("console.join.lookup_failed")}
          </Banner>
        </Show>
        <Show
          when={
            props.inviteLookupStatus !== "loading" &&
            props.inviteLookupStatus !== "invalid" &&
            !(props.inviteLookupStatus === "error" && !props.account)
          }
        >
          <Show
            when={props.account}
            fallback={
              <>
                <Show when={props.inviteQuota !== null}>
                  <p class="host__join-account" role="status">
                    {t(
                      props.inviteQuota === 1
                        ? "console.join.quota_new_one"
                        : "console.join.quota_new",
                      { count: props.inviteQuota ?? 0 },
                    )}
                  </p>
                </Show>
                <ExternalProviders
                  providers={props.config?.external_providers ?? []}
                  invite={props.inviteToken}
                  disabled={props.busy}
                />
                <Show
                  when={passwordLogin()}
                  fallback={<p class="host__muted">{t("console.join.external_hint")}</p>}
                >
                  <Show when={(props.config?.external_providers?.length ?? 0) > 0}>
                    <div class="host__join-divider">
                      {t(
                        requireEmail()
                          ? "console.join.email_divider"
                          : "console.join.username_divider",
                      )}
                    </div>
                  </Show>
                  <form
                    onSubmit={(event) => props.redeemInvitation(event)}
                    aria-busy={props.busy ? "true" : "false"}
                  >
                    <div class="host__email-field">
                      <Field
                        label={t(requireEmail() ? "console.email" : "auth.identifier.username")}
                      >
                        <Input
                          type={requireEmail() ? "email" : "text"}
                          value={props.email}
                          onInput={(event) => props.updateInviteEmail(event.currentTarget.value)}
                          autocomplete={requireEmail() ? "email" : "username"}
                          autocapitalize="none"
                          spellcheck={false}
                          disabled={props.busy}
                          required
                        />
                      </Field>
                      <Show when={emailCodeRequired()}>
                        <Button
                          variant="quiet"
                          class="host__send-code"
                          onClick={() => void sendCode()}
                          disabled={props.busy || cooldown.active()}
                          ariaControls={props.inviteCodeSent ? "host-invite-code" : undefined}
                        >
                          {sendCodeLabel()}
                        </Button>
                      </Show>
                    </div>
                    <Show when={emailCodeRequired() && props.inviteCodeSent}>
                      <Field
                        label={t("console.join.code")}
                        forId="host-invite-code"
                        hintId="host-invite-code-hint"
                        hint={t("console.join.code_hint")}
                      >
                        <Input
                          id="host-invite-code"
                          ref={(element) => {
                            props.setCodeInput(element);
                          }}
                          class="host__code"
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
                          disabled={props.busy}
                          required
                        />
                      </Field>
                    </Show>
                    <Field
                      label={t(
                        requireEmail() ? "console.display_name" : "auth.register.displayName",
                      )}
                    >
                      <Input
                        value={props.displayName}
                        onInput={(event) => props.setDisplayName(event.currentTarget.value)}
                        autocomplete="name"
                        disabled={props.busy}
                        required={requireEmail()}
                      />
                    </Field>
                    <Field label={t("console.password")}>
                      <PasswordInput
                        value={props.password}
                        onInput={(event) => props.setPassword(event.currentTarget.value)}
                        autocomplete="new-password"
                        minlength={8}
                        disabled={props.busy}
                        required
                        showLabel={t("common.showSecret")}
                        hideLabel={t("common.hideSecret")}
                      />
                    </Field>
                    <Button
                      variant="primary"
                      type="submit"
                      disabled={props.busy || (emailCodeRequired() && !props.inviteCodeSent)}
                    >
                      {props.busy ? t("console.join.creating") : t("console.join.create")}
                    </Button>
                  </form>
                  <div class="host__join-switch">
                    <Button
                      variant="quiet"
                      onClick={() => props.switchInviteMode(true)}
                      disabled={props.busy}
                    >
                      {t("console.join.login_switch")}
                    </Button>
                  </div>
                </Show>
              </>
            }
          >
            <form
              onSubmit={(event) => props.acceptInvitation(event)}
              aria-busy={props.busy ? "true" : "false"}
            >
              <p class="host__join-account">
                {t("console.join.current", {
                  email: props.account?.email ?? props.account?.username ?? "",
                })}
              </p>
              <Show when={props.inviteQuota !== null}>
                <p class="host__join-account" role="status">
                  {t("console.join.quota_preview", {
                    current: props.account?.space_quota ?? 0,
                    max: props.inviteQuotaTarget ?? 0,
                  })}
                </p>
              </Show>
              <Show when={props.inviteQuotaFailed}>
                <Banner tone="error" class="host__error">
                  {t("console.error.generic")}
                </Banner>
              </Show>
              <Show when={props.inviteQuotaEnough}>
                <Banner tone="success" role="status" class="host__notice">
                  {t("console.join.already_enough")}
                </Banner>
              </Show>
              <Show when={!props.inviteQuotaEnough}>
                <Button variant="primary" type="submit" disabled={props.busy}>
                  {props.busy ? t("console.join.accepting") : t("console.join.accept")}
                </Button>
              </Show>
            </form>
          </Show>
        </Show>
      </section>
    </Show>
  );
}
