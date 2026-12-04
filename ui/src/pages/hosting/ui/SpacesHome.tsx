//! The signed-in Host home: email verification, Space cards and creation.

import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { Account, CreatedSpaceInvitation, Space } from "../model/hostTypes";

export interface SpacesHomeProps {
  account: Account | null;
  spaces: Space[];
  ownedSpaceCount: number;
  busy: boolean;
  spaceName: string;
  spaceAddress: string;
  renaming: string | null;
  renameTo: string;
  generatedSpaceInvitation: (CreatedSpaceInvitation & { spaceName: string }) | null;
  generatingSpaceInvitation: string | null;
  spaceInvitationCopied: boolean;
  emailVerification: boolean;
  domain: string;
  emailCode: string;
  emailCodeSent: boolean;
  emailCodeBusy: "request" | "verify" | null;
  emailVerificationError: string | null;
  invitationControls: () => JSX.Element;
  setSpaceName: (value: string) => void;
  setSpaceAddress: (value: string) => void;
  setRenaming: (value: string | null) => void;
  setRenameTo: (value: string) => void;
  setEmailCode: (value: string) => void;
  setEmailVerificationError: (message: string | null) => void;
  setSpacesHeading: (element: HTMLHeadingElement) => void;
  setEmailCodeInput: (element: HTMLInputElement) => void;
  setSpaceInviteUrl: (element: HTMLInputElement) => void;
  ownsSpace: (space: Space) => boolean;
  managesSpace: (space: Space) => boolean;
  create: (event: SubmitEvent) => void;
  rename: (space: Space) => void;
  submitRename: (event: SubmitEvent, space: Space) => void;
  requestEmailCode: () => void;
  verifyEmail: (event: SubmitEvent) => void;
  requestDeleteSpace: (space: Space, trigger: HTMLButtonElement) => void;
  requestLeaveSpace: (space: Space, trigger: HTMLButtonElement) => void;
  requestSpaceMembers: (space: Space, trigger: HTMLButtonElement) => void;
  requestSpaceInvitations: (space: Space, trigger: HTMLButtonElement) => void;
  generateSpaceInvitation: (space: Space, event: MouseEvent) => void;
  copySpaceInvitation: () => Promise<void>;
  dismissSpaceInvitation: () => void;
  open: (space: Space) => void;
}

export default function SpacesHome(props: SpacesHomeProps) {
  return (
    <>
      <section class="host__section">
        <div class="host__section-head">
          <h1
            ref={(element) => {
              props.setSpacesHeading(element);
            }}
            tabindex="-1"
          >
            {t("host.spaces.title")}
          </h1>
          <span class="host__muted">
            {t("host.spaces.quota", {
              used: props.ownedSpaceCount,
              total: props.account?.space_quota ?? 0,
            })}
          </span>
        </div>
        <Show when={props.emailVerification && props.account?.email_verified === false}>
          <section
            class="host__verify"
            aria-labelledby="host-verify-title"
            aria-busy={props.busy ? "true" : "false"}
          >
            <div class="host__verify-head">
              <div class="host__verify-copy">
                <h2 id="host-verify-title">{t("host.verify.title")}</h2>
                <p class="host__muted">{t("host.verify.hint")}</p>
              </div>
              <Show when={!props.emailCodeSent}>
                <button
                  class="btn btn--primary"
                  type="button"
                  onClick={props.requestEmailCode}
                  disabled={props.busy}
                >
                  {props.emailCodeBusy === "request"
                    ? t("host.verify.sending")
                    : t("host.verify.send")}
                </button>
              </Show>
            </div>
            <Show when={props.emailCodeSent}>
              <form
                id="host-verify-form"
                class="host__verify-form"
                onSubmit={props.verifyEmail}
                aria-busy={props.busy ? "true" : "false"}
              >
                <p class="host__muted host__verify-sent" role="status">
                  {t("host.verify.sent", { email: props.account?.email ?? "" })}
                </p>
                <label class="field host__verify-code" for="host-verify-code">
                  <span class="field__label">{t("host.verify.code")}</span>
                  <input
                    id="host-verify-code"
                    ref={(element) => {
                      props.setEmailCodeInput(element);
                    }}
                    class="input host__code"
                    type="text"
                    inputmode="numeric"
                    pattern="[0-9]{6}"
                    maxlength={6}
                    value={props.emailCode}
                    onInput={(event) => {
                      props.setEmailCode(event.currentTarget.value.replace(/\D/g, "").slice(0, 6));
                      props.setEmailVerificationError(null);
                    }}
                    autocomplete="one-time-code"
                    autocapitalize="off"
                    spellcheck={false}
                    aria-describedby="host-verify-code-hint"
                    disabled={props.busy}
                    required
                  />
                  <span id="host-verify-code-hint" class="field__hint">
                    {t("host.verify.code_hint")}
                  </span>
                </label>
                <div class="host__verify-actions">
                  <button class="btn btn--primary" type="submit" disabled={props.busy}>
                    {props.emailCodeBusy === "verify"
                      ? t("host.verify.verifying")
                      : t("host.verify.action")}
                  </button>
                  <button
                    class="btn btn--quiet"
                    type="button"
                    onClick={props.requestEmailCode}
                    disabled={props.busy}
                  >
                    {props.emailCodeBusy === "request"
                      ? t("host.verify.sending")
                      : t("host.verify.resend")}
                  </button>
                </div>
              </form>
            </Show>
            <Show when={props.emailVerificationError}>
              <p class="host__verify-error" role="alert">
                {props.emailVerificationError}
              </p>
            </Show>
          </section>
        </Show>
        <Show
          when={props.spaces.length > 0}
          fallback={<p class="host__muted">{t("host.spaces.empty")}</p>}
        >
          <ul class="host__spaces">
            <For each={props.spaces}>
              {(space) => (
                <li class="host__space">
                  <div class="host__space-main">
                    <strong>{space.name}</strong>
                    <span class="host__address">
                      {space.address}.{props.domain}
                    </span>
                    <Show when={space.status !== "active"}>
                      <span class="host__badge">{t("host.spaces.paused")}</span>
                    </Show>
                  </div>
                  <Show
                    when={
                      props.renaming === space.id &&
                      props.ownsSpace(space) &&
                      space.status === "active"
                    }
                    fallback={
                      <div class="host__space-actions">
                        <Show when={!props.ownsSpace(space)}>
                          <span class="host__badge">
                            {space.role === "admin"
                              ? t("host.space_invite.role.admin")
                              : t("host.space_invite.role.member")}
                          </span>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={(event) => props.requestLeaveSpace(space, event.currentTarget)}
                            disabled={props.busy}
                            aria-label={t("host.space_leave.aria", { name: space.name })}
                          >
                            {t("host.space_leave.action")}
                          </button>
                        </Show>
                        <Show when={props.managesSpace(space)}>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={(event) =>
                              props.requestSpaceMembers(space, event.currentTarget)
                            }
                            disabled={props.busy}
                            aria-label={t("host.space_members.aria", { name: space.name })}
                          >
                            {t("host.space_members.action")}
                          </button>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={(event) =>
                              props.requestSpaceInvitations(space, event.currentTarget)
                            }
                            disabled={props.busy}
                            aria-label={t("host.space_invitations.aria", {
                              name: space.name,
                            })}
                          >
                            {t("host.space_invitations.action")}
                          </button>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={(event) => props.generateSpaceInvitation(space, event)}
                            disabled={props.busy || space.status !== "active"}
                            aria-label={t("host.space_invite.invite_aria", {
                              name: space.name,
                            })}
                          >
                            {props.generatingSpaceInvitation === space.id
                              ? t("host.space_invite.generating")
                              : t("host.space_invite.invite")}
                          </button>
                        </Show>
                        <Show when={props.ownsSpace(space)}>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={() => props.rename(space)}
                            disabled={props.busy || space.status !== "active"}
                          >
                            {t("host.spaces.rename")}
                          </button>
                          <button
                            class="btn btn--danger"
                            type="button"
                            onClick={(event) =>
                              props.requestDeleteSpace(space, event.currentTarget)
                            }
                            disabled={props.busy}
                            aria-label={t("host.space_delete.aria", { name: space.name })}
                          >
                            {t("host.space_delete.action")}
                          </button>
                        </Show>
                        <button
                          class="btn btn--primary"
                          type="button"
                          onClick={() => props.open(space)}
                          disabled={props.busy || space.status !== "active"}
                        >
                          {t("host.spaces.open")}
                        </button>
                      </div>
                    }
                  >
                    <form
                      class="host__rename"
                      onSubmit={(event) => props.submitRename(event, space)}
                    >
                      <input
                        class="input"
                        value={props.renameTo}
                        onInput={(event) => props.setRenameTo(event.currentTarget.value)}
                        required
                      />
                      <button class="btn btn--primary" type="submit" disabled={props.busy}>
                        {t("host.spaces.rename_action")}
                      </button>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        onClick={() => props.setRenaming(null)}
                      >
                        {t("common.cancel")}
                      </button>
                    </form>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={props.generatedSpaceInvitation}>
          {(generated) => (
            <section class="host__space-invite-link" aria-labelledby="host-space-invite-link-title">
              <div class="host__space-invite-link-head">
                <div>
                  <h2 id="host-space-invite-link-title">{t("host.space_invite.link_title")}</h2>
                  <p class="host__muted">
                    {t("host.space_invite.link_hint", {
                      space: generated().spaceName,
                    })}
                  </p>
                </div>
                <button
                  class="btn btn--quiet"
                  type="button"
                  onClick={props.dismissSpaceInvitation}
                  disabled={props.busy}
                >
                  {t("host.space_invite.done")}
                </button>
              </div>
              <label class="field">
                <span class="field__label">{t("host.space_invite.link")}</span>
                <input
                  ref={(element) => {
                    props.setSpaceInviteUrl(element);
                  }}
                  class="input host__space-invite-url mono"
                  readonly
                  value={generated().url}
                  onFocus={(event) => event.currentTarget.select()}
                  spellcheck={false}
                />
              </label>
              <p class="host__muted">{t("host.space_invite.once")}</p>
              <div class="host__space-invite-link-actions">
                <button
                  class="btn btn--primary"
                  type="button"
                  onClick={() => void props.copySpaceInvitation()}
                  disabled={props.busy}
                >
                  {props.spaceInvitationCopied
                    ? t("host.space_invite.copied")
                    : t("host.space_invite.copy")}
                </button>
              </div>
            </section>
          )}
        </Show>
      </section>

      <section class="host__card host__create">
        <h2>{t("host.create.title")}</h2>
        <p class="host__muted">{t("host.create.hint")}</p>
        <form onSubmit={props.create}>
          <label class="field">
            <span class="field__label">{t("host.create.name")}</span>
            <input
              class="input"
              value={props.spaceName}
              onInput={(event) => props.setSpaceName(event.currentTarget.value)}
              placeholder={t("host.create.name_hint")}
              required
            />
          </label>
          <label class="field">
            <span class="field__label">{t("host.create.address")}</span>
            <input
              class="input"
              value={props.spaceAddress}
              onInput={(event) => props.setSpaceAddress(event.currentTarget.value)}
              placeholder={t("host.create.address_hint")}
              pattern="[a-z0-9][a-z0-9-]*[a-z0-9]"
            />
          </label>
          <button class="btn btn--primary" type="submit" disabled={props.busy}>
            {props.busy ? t("host.working") : t("host.create.action")}
          </button>
        </form>
      </section>

      <Show when={props.account?.is_operator}>
        <section class="host__section host__operator" aria-labelledby="host-operator-title">
          <div class="host__section-head">
            <h2 id="host-operator-title">{t("host.operator.title")}</h2>
            <a class="btn btn--quiet" href="/admin">
              {t("host.admin.title")}
            </a>
          </div>
          <p class="host__muted">{t("host.operator.hint")}</p>
          {props.invitationControls()}
        </section>
      </Show>
    </>
  );
}
