//! Operator invitation controls in the administrator view.

import { createUniqueId, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { CopyState } from "@/shared/lib/copyFeedback";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import StatePill from "@/shared/ui/StatePill";
import { invitationTime } from "../model/hostFormat";
import type { Invitation } from "../model/hostTypes";

const invitationStatusKeys = {
  pending: "console.operator.status.pending",
  used: "console.operator.status.used",
  expired: "console.operator.status.expired",
} as const;

export interface OperatorInvitationControlsProps {
  busy: boolean;
  invitationQuota: string;
  setInvitationQuota: (value: string) => void;
  generateInvitation: (event: SubmitEvent) => void;
  generatedLink: string | null;
  copyState: CopyState;
  copyInvitation: () => Promise<void>;
  invitations: Invitation[];
  armedRevoke: string | null;
  setArmedRevoke: (invitation: string | null) => void;
  revokeInvitation: (invitation: Invitation) => void;
  invitationStatus: (invitation: Invitation) => "pending" | "used" | "expired";
  setInviteUrl: (element: HTMLInputElement) => void;
}

export default function OperatorInvitationControls(props: OperatorInvitationControlsProps) {
  const quotaHintId = createUniqueId();
  return (
    <>
      <form
        class="host__invite-form"
        onSubmit={props.generateInvitation}
        aria-busy={props.busy ? "true" : "false"}
      >
        <label class="field host__quota">
          <span class="field__label">{t("console.operator.quota")}</span>
          <input
            class="input"
            type="number"
            min="1"
            max="100"
            step="1"
            inputmode="numeric"
            aria-describedby={quotaHintId}
            value={props.invitationQuota}
            onInput={(event) => props.setInvitationQuota(event.currentTarget.value)}
            required
          />
        </label>
        <span id={quotaHintId} class="field__hint host__invite-hint">
          {t("console.operator.quota_hint")}
        </span>
        <button class="btn btn--primary host__invite-submit" type="submit" disabled={props.busy}>
          {props.busy ? t("console.operator.generating") : t("console.operator.generate")}
        </button>
      </form>

      <Show when={props.generatedLink}>
        {(link) => (
          <div class="host__generated">
            <label class="field">
              <span class="field__label">{t("console.operator.link")}</span>
              <input
                ref={(element) => {
                  props.setInviteUrl(element);
                }}
                class="input host__invite-url mono"
                readonly
                value={link()}
                onFocus={(event) => event.currentTarget.select()}
              />
            </label>
            <p class="host__muted">{t("console.operator.once")}</p>
            <div class="host__generated-actions">
              <button
                class="btn btn--quiet"
                type="button"
                onClick={() => void props.copyInvitation()}
                disabled={props.busy || props.copyState === "working"}
              >
                <Icon name={props.copyState === "copied" ? "check" : "copy"} size="sm" />
                {props.copyState === "copied"
                  ? t("console.operator.copied")
                  : t("console.operator.copy")}
              </button>
              <span class="sr-only" role="status" aria-live="polite">
                {props.copyState === "copied" ? t("console.operator.copied") : ""}
              </span>
            </div>
            <Show when={props.copyState === "failed"}>
              <p class="form__error" role="alert">
                {t("console.operator.copy_failed")}
              </p>
            </Show>
          </div>
        )}
      </Show>

      <Show
        when={props.invitations.length > 0}
        fallback={<p class="host__muted">{t("console.operator.empty")}</p>}
      >
        <ul class="host__invitations">
          <For each={props.invitations}>
            {(invitation) => {
              const status = props.invitationStatus(invitation);
              return (
                <li class="host__invitation">
                  <div class="host__invitation-main">
                    <code class="host__invitation-id">{invitation.id}</code>
                    <div class="host__invitation-meta">
                      <StatePill
                        class="host__status"
                        state={
                          status === "used"
                            ? "connected"
                            : status === "pending"
                              ? "attention"
                              : "idle"
                        }
                        label={t(invitationStatusKeys[status])}
                      />
                      <span>{t("console.operator.quota_value", { count: invitation.quota })}</span>
                      <span>
                        {t("console.operator.expires", {
                          time: invitationTime(invitation.expires_at),
                        })}
                      </span>
                    </div>
                  </div>
                  <Show when={status === "pending"}>
                    <InlineConfirm
                      armed={props.armedRevoke === invitation.id}
                      label={t("console.operator.revoke")}
                      ariaLabel={t("console.operator.revoke_aria", { id: invitation.id })}
                      confirmLabel={t("console.operator.revoke_armed")}
                      hint={t("settings.people.revoke.hint")}
                      disabled={props.busy}
                      onArm={() => props.setArmedRevoke(invitation.id)}
                      onCancel={() => props.setArmedRevoke(null)}
                      onConfirm={async () => props.revokeInvitation(invitation)}
                    />
                  </Show>
                </li>
              );
            }}
          </For>
        </ul>
      </Show>
    </>
  );
}
