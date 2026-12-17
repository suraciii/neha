//! Operator invitation controls in the administrator view.

import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyButton from "@/shared/ui/CopyButton";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input } from "@/shared/ui/Field";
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
  invitations: Invitation[];
  armedRevoke: string | null;
  setArmedRevoke: (invitation: string | null) => void;
  revokeInvitation: (invitation: Invitation) => void;
  invitationStatus: (invitation: Invitation) => "pending" | "used" | "expired";
  setInviteUrl: (element: HTMLInputElement) => void;
}

export default function OperatorInvitationControls(props: OperatorInvitationControlsProps) {
  const quotaHintId = createUniqueId();
  const [copyFailed, setCopyFailed] = createSignal(false);
  let linkInput: HTMLInputElement | undefined;
  // A failure belongs to the link it happened on; a newly generated link
  // starts clean.
  createEffect(
    () => props.generatedLink,
    () => {
      setCopyFailed(false);
    },
  );
  return (
    <>
      <form
        class="host__invite-form"
        onSubmit={props.generateInvitation}
        aria-busy={props.busy ? "true" : "false"}
      >
        <Field label={t("console.operator.quota")} class="host__quota" hintId={quotaHintId}>
          <Input
            type="number"
            min="1"
            max="100"
            step="1"
            inputmode="numeric"
            ariaDescribedBy={quotaHintId}
            value={props.invitationQuota}
            onInput={(event) => props.setInvitationQuota(event.currentTarget.value)}
            required
          />
        </Field>
        <span id={quotaHintId} class="field__hint host__invite-hint">
          {t("console.operator.quota_hint")}
        </span>
        <Button variant="primary" class="host__invite-submit" type="submit" disabled={props.busy}>
          {props.busy ? t("console.operator.generating") : t("console.operator.generate")}
        </Button>
      </form>

      <Show when={props.generatedLink}>
        {(link) => (
          <div class="host__generated">
            <Field label={t("console.operator.link")}>
              <Input
                ref={(element) => {
                  linkInput = element;
                  props.setInviteUrl(element);
                }}
                class="host__invite-url mono"
                readonly
                value={link()}
                onFocus={(event) => event.currentTarget.select()}
              />
            </Field>
            <p class="host__muted">{t("console.operator.once")}</p>
            <div class="host__generated-actions">
              <CopyButton
                value={link()}
                label={t("console.operator.copy")}
                copiedLabel={t("console.operator.copied")}
                failedLabel={t("console.operator.copy_failed")}
                disabled={props.busy}
                fallbackElement={() => linkInput}
                onResult={(outcome) => setCopyFailed(outcome === "failed")}
              />
            </div>
            <Show when={copyFailed()}>
              <Banner tone="error">{t("console.operator.copy_failed")}</Banner>
            </Show>
          </div>
        )}
      </Show>

      <Show
        when={props.invitations.length > 0}
        fallback={<EmptyState align="start" size="sm" title={t("console.operator.empty")} />}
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
