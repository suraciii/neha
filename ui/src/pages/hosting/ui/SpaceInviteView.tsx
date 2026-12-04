//! The Host App's Space invitation route.

import { Show } from "solid-js";
import { t } from "@/shared/i18n";

export type SpaceInviteMode = "login" | "register";

export interface SpaceInvitationLookup {
  space_name: string;
  space_address: string;
  inviter: string;
  role: "member";
}

export interface SpaceInviteViewProps {
  spaceInviteToken: string;
  spaceInviteLookup: SpaceInvitationLookup | null;
  spaceInviteLookupBusy: boolean;
  spaceInviteLookupError: "invalid" | "failed" | null;
  spaceInviteNeedsName: boolean;
  spaceInviteName: string;
  spaceInviteNameError: string | null;
  spaceInviteMode: SpaceInviteMode;
  spaceRegisterCode: string;
  spaceRegisterCodeSent: boolean;
  account: { email: string; display_name?: string } | null;
  config: { email_verification: boolean; domain: string } | null;
  busy: boolean;
  email: string;
  displayName: string;
  password: string;
  sendingCode: "invite" | "reset" | "space" | null;
  setSpaceRegisterCode: (value: string) => void;
  setDisplayName: (value: string) => void;
  setPassword: (value: string) => void;
  setSpaceInviteName: (value: string) => void;
  setSpaceInviteNameError: (message: string | null) => void;
  setSpaceInviteLookupAttempt: (update: (current: number) => number) => void;
  setError: (message: string | null) => void;
  setEmail: (value: string) => void;
  setEmailInput: (element: HTMLInputElement) => void;
  setRegisterCodeInput: (element: HTMLInputElement) => void;
  setRegisterPasswordInput: (element: HTMLInputElement) => void;
  setNameInput: (element: HTMLInputElement) => void;
  switchSpaceInviteMode: (mode: SpaceInviteMode) => void;
  updateSpaceRegisterEmail: (value: string) => void;
  sendSpaceRegisterCode: () => void;
  registerSpaceInvitation: (event: SubmitEvent) => void;
  acceptSpaceInvitation: (event: SubmitEvent) => void;
  login: (event: SubmitEvent) => void;
}

export default function SpaceInviteView(props: SpaceInviteViewProps) {
  return (
    <Show
      when={props.spaceInviteToken}
      fallback={
        <section class="host__card">
          <h1>{t("host.space_invite.title")}</h1>
          <p class="host__error" role="alert">
            {t("host.space_invite.missing")}
          </p>
          <a class="btn btn--quiet" href="/">
            {t("host.space_invite.back")}
          </a>
        </section>
      }
    >
      <section
        class="host__card host__space-invite"
        aria-busy={props.spaceInviteLookupBusy || props.busy ? "true" : "false"}
      >
        <h1>{t("host.space_invite.title")}</h1>
        <Show
          when={props.spaceInviteLookupBusy}
          fallback={
            <Show
              when={props.spaceInviteLookupError === "invalid"}
              fallback={
                <Show
                  when={props.spaceInviteLookupError === "failed"}
                  fallback={
                    <Show when={props.spaceInviteLookup}>
                      {(lookup) => (
                        <>
                          <dl class="host__space-invite-details">
                            <div>
                              <dt>{t("host.space_invite.space")}</dt>
                              <dd>{lookup().space_name}</dd>
                            </div>
                            <div>
                              <dt>{t("host.space_invite.address")}</dt>
                              <dd class="host__address">
                                {props.config?.domain
                                  ? `${lookup().space_address}.${props.config?.domain}`
                                  : lookup().space_address}
                              </dd>
                            </div>
                            <div>
                              <dt>{t("host.space_invite.inviter")}</dt>
                              <dd>{lookup().inviter}</dd>
                            </div>
                            <div>
                              <dt>{t("host.space_invite.role")}</dt>
                              <dd>{t("host.space_invite.role.member")}</dd>
                            </div>
                          </dl>
                          <Show
                            when={props.account}
                            fallback={
                              <>
                                <p class="host__muted">{t("host.space_register.login_hint")}</p>
                                <fieldset
                                  class="host__join-switch"
                                  aria-label={t("host.space_register.tabs_label")}
                                >
                                  <button
                                    class="btn btn--quiet"
                                    type="button"
                                    aria-pressed={
                                      props.spaceInviteMode === "login" ? "true" : "false"
                                    }
                                    onClick={() => props.switchSpaceInviteMode("login")}
                                    disabled={props.busy}
                                  >
                                    {t("host.login.action")}
                                  </button>
                                  <button
                                    class="btn btn--quiet"
                                    type="button"
                                    aria-pressed={
                                      props.spaceInviteMode === "register" ? "true" : "false"
                                    }
                                    onClick={() => props.switchSpaceInviteMode("register")}
                                    disabled={props.busy}
                                  >
                                    {t("host.space_register.create")}
                                  </button>
                                </fieldset>
                                <Show
                                  when={props.spaceInviteMode === "login"}
                                  fallback={
                                    <form
                                      onSubmit={props.registerSpaceInvitation}
                                      aria-busy={props.busy ? "true" : "false"}
                                    >
                                      <div class="host__email-field">
                                        <label class="field">
                                          <span class="field__label">{t("host.email")}</span>
                                          <input
                                            ref={(element) => {
                                              props.setEmailInput(element);
                                            }}
                                            class="input"
                                            type="email"
                                            value={props.email}
                                            onInput={(event) =>
                                              props.updateSpaceRegisterEmail(
                                                event.currentTarget.value,
                                              )
                                            }
                                            autocomplete="email"
                                            disabled={props.busy}
                                            required
                                          />
                                        </label>
                                        <Show when={props.config?.email_verification === true}>
                                          <button
                                            class="btn btn--quiet host__send-code"
                                            type="button"
                                            onClick={props.sendSpaceRegisterCode}
                                            disabled={props.busy}
                                            aria-controls={
                                              props.spaceRegisterCodeSent
                                                ? "host-space-register-code"
                                                : undefined
                                            }
                                          >
                                            {props.sendingCode === "space"
                                              ? t("host.space_register.sending_code")
                                              : props.spaceRegisterCodeSent
                                                ? t("host.space_register.resend_code")
                                                : t("host.space_register.send_code")}
                                          </button>
                                        </Show>
                                      </div>
                                      <Show
                                        when={
                                          props.config?.email_verification === true &&
                                          props.spaceRegisterCodeSent
                                        }
                                      >
                                        <label class="field" for="host-space-register-code">
                                          <span class="field__label">
                                            {t("host.space_register.code")}
                                          </span>
                                          <input
                                            id="host-space-register-code"
                                            ref={(element) => {
                                              props.setRegisterCodeInput(element);
                                            }}
                                            class="input host__code"
                                            type="text"
                                            inputmode="numeric"
                                            pattern="[0-9]{6}"
                                            maxlength={6}
                                            value={props.spaceRegisterCode}
                                            onInput={(event) => {
                                              props.setSpaceRegisterCode(
                                                event.currentTarget.value
                                                  .replace(/\D/g, "")
                                                  .slice(0, 6),
                                              );
                                              props.setError(null);
                                            }}
                                            autocomplete="one-time-code"
                                            autocapitalize="off"
                                            spellcheck={false}
                                            aria-describedby="host-space-register-code-hint"
                                            disabled={props.busy}
                                            required
                                          />
                                          <span
                                            id="host-space-register-code-hint"
                                            class="field__hint"
                                          >
                                            {t("host.space_register.code_hint")}
                                          </span>
                                        </label>
                                      </Show>
                                      <label class="field">
                                        <span class="field__label">{t("host.display_name")}</span>
                                        <input
                                          class="input"
                                          value={props.displayName}
                                          onInput={(event) =>
                                            props.setDisplayName(event.currentTarget.value)
                                          }
                                          autocomplete="name"
                                          maxlength={64}
                                          disabled={props.busy}
                                          required
                                        />
                                      </label>
                                      <label class="field">
                                        <span class="field__label">{t("host.password")}</span>
                                        <input
                                          ref={(element) => {
                                            props.setRegisterPasswordInput(element);
                                          }}
                                          class="input"
                                          type="password"
                                          value={props.password}
                                          onInput={(event) =>
                                            props.setPassword(event.currentTarget.value)
                                          }
                                          autocomplete="new-password"
                                          minlength={8}
                                          aria-describedby="host-space-register-password-hint"
                                          disabled={props.busy}
                                          required
                                        />
                                        <span
                                          id="host-space-register-password-hint"
                                          class="field__hint"
                                        >
                                          {t("host.space_register.password_hint")}
                                        </span>
                                      </label>
                                      <button
                                        class="btn btn--primary"
                                        type="submit"
                                        disabled={
                                          props.busy ||
                                          (props.config?.email_verification === true &&
                                            !props.spaceRegisterCodeSent)
                                        }
                                      >
                                        {props.sendingCode === "space"
                                          ? t("host.space_register.sending_code")
                                          : props.busy
                                            ? t("host.space_register.creating")
                                            : t("host.space_register.action")}
                                      </button>
                                    </form>
                                  }
                                >
                                  <form
                                    onSubmit={props.login}
                                    aria-busy={props.busy ? "true" : "false"}
                                  >
                                    <label class="field">
                                      <span class="field__label">{t("host.email")}</span>
                                      <input
                                        ref={(element) => {
                                          props.setEmailInput(element);
                                        }}
                                        class="input"
                                        type="email"
                                        value={props.email}
                                        onInput={(event) => {
                                          props.setEmail(event.currentTarget.value);
                                          props.setError(null);
                                        }}
                                        autocomplete="email"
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
                                        onInput={(event) =>
                                          props.setPassword(event.currentTarget.value)
                                        }
                                        autocomplete="current-password"
                                        disabled={props.busy}
                                        required
                                      />
                                    </label>
                                    <button
                                      class="btn btn--primary"
                                      type="submit"
                                      disabled={props.busy}
                                    >
                                      {props.busy ? t("host.working") : t("host.login.action")}
                                    </button>
                                  </form>
                                </Show>
                              </>
                            }
                          >
                            <form
                              onSubmit={props.acceptSpaceInvitation}
                              aria-busy={props.busy ? "true" : "false"}
                            >
                              <p class="host__join-account">
                                {t("host.space_invite.current", {
                                  email: props.account?.email ?? "",
                                })}
                              </p>
                              <Show when={props.spaceInviteNeedsName}>
                                <label class="field" for="host-space-invite-name">
                                  <span class="field__label">{t("host.space_invite.name")}</span>
                                  <input
                                    id="host-space-invite-name"
                                    ref={(element) => {
                                      props.setNameInput(element);
                                    }}
                                    class="input"
                                    type="text"
                                    value={props.spaceInviteName}
                                    onInput={(event) => {
                                      props.setSpaceInviteName(event.currentTarget.value);
                                      props.setSpaceInviteNameError(null);
                                    }}
                                    autocomplete="off"
                                    minlength={1}
                                    aria-describedby="host-space-invite-name-hint"
                                    aria-invalid={props.spaceInviteNameError ? "true" : undefined}
                                    disabled={props.busy}
                                    required
                                  />
                                  <span id="host-space-invite-name-hint" class="field__hint">
                                    {t("host.space_invite.name_hint")}
                                  </span>
                                </label>
                                <Show when={props.spaceInviteNameError}>
                                  <p class="host__error" role="alert">
                                    {props.spaceInviteNameError}
                                  </p>
                                </Show>
                              </Show>
                              <button class="btn btn--primary" type="submit" disabled={props.busy}>
                                {props.busy
                                  ? t("host.space_invite.joining")
                                  : props.spaceInviteNeedsName
                                    ? t("host.space_invite.retry_name")
                                    : t("host.space_invite.join")}
                              </button>
                            </form>
                          </Show>
                        </>
                      )}
                    </Show>
                  }
                >
                  <p class="host__error" role="alert">
                    {t("host.space_invite.lookup_failed")}
                  </p>
                  <div class="host__space-invite-actions">
                    <button
                      class="btn btn--primary"
                      type="button"
                      onClick={() => props.setSpaceInviteLookupAttempt((current) => current + 1)}
                      disabled={props.busy}
                    >
                      {t("host.space_invite.retry")}
                    </button>
                    <a class="btn btn--quiet" href="/">
                      {t("host.space_invite.back")}
                    </a>
                  </div>
                </Show>
              }
            >
              <p class="host__error" role="alert">
                {t("host.space_invite.invalid")}
              </p>
              <a class="btn btn--quiet" href="/">
                {t("host.space_invite.back")}
              </a>
            </Show>
          }
        >
          <p class="host__muted" role="status">
            {t("host.space_invite.lookup_loading")}
          </p>
        </Show>
      </section>
    </Show>
  );
}
