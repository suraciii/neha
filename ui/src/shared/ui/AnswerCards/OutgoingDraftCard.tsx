import { createEffect, createSignal, Show, untrack } from "solid-js";

import type { BotPicture, OutgoingDraft, OutgoingDraftValues } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  normalizeOutgoingDraftValues,
  OUTGOING_DRAFT_ERROR_KEYS,
  outgoingDraftCopyText,
  outgoingDraftMapsField,
  outgoingDraftSourceLabel,
  safeReplyLink,
  validateOutgoingDraft,
} from "@/shared/lib/approvals";
import { createCopyFeedback } from "@/shared/lib/copyFeedback";
import { escapeControls } from "@/shared/lib/format";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import { Field, Input, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import "./ApprovalCard.css";
import "./OutgoingDraftCard.css";

export interface OutgoingDraftCardProps {
  draft: OutgoingDraft;
  // The card's identity. When a reused timeline slot moves to another draft,
  // the local fields follow the new draft instead of keeping old edits.
  cardKey?: string;
  // The answer already recorded on the card, when one exists.
  decided?: boolean | null;
  // The final values the User sent, when the Space recorded them.
  decidedValues?: OutgoingDraftValues | null;
  expired?: boolean;
  pending?: boolean;
  // Whether the fields may be edited. False keeps them read-only but still
  // lets the reader send the original draft or discard it.
  editable?: boolean;
  // An older Space cannot accept edited values; say so plainly.
  showOldServerHint?: boolean;
  // Whether the reader may answer this card at all.
  canAnswer?: boolean;
  // A retained Chat whose Bot is no longer available shows details only.
  unavailable?: boolean;
  // Embed inside another card or sheet row that already owns the heading.
  embedded?: boolean;
  botName?: string;
  botPicture?: BotPicture | null;
  subagentTitle?: string | null;
  waitingName?: string;
  onSend?: (values: OutgoingDraftValues) => void;
  onDecline?: () => void;
  onOpenConversation?: () => void;
}

// One editable outgoing draft: the User checks recipient, subject, and body,
// edits them in place, then sends or discards. An older Space keeps the
// fields read-only and sends the original draft. Once answered, the card
// freezes on the final values and can only be copied.
export default function OutgoingDraftCard(props: OutgoingDraftCardProps) {
  const [to, setTo] = createSignal(untrack(() => props.draft.values.to));
  const [subject, setSubject] = createSignal(untrack(() => props.draft.values.subject ?? ""));
  const [body, setBody] = createSignal(untrack(() => props.draft.values.body));
  const copyFeedback = createCopyFeedback();

  let shownCard = untrack(() => props.cardKey);
  createEffect(
    () => ({ key: props.cardKey, values: props.draft.values }),
    (next) => {
      if (next.key === undefined || next.key === shownCard) return;
      shownCard = next.key;
      setTo(next.values.to);
      setSubject(next.values.subject ?? "");
      setBody(next.values.body);
      copyFeedback.reset();
    },
  );

  const frozen = () => props.expired === true || props.decided === true || props.decided === false;
  const waiting = () => !frozen();
  const canAnswerNow = () => props.canAnswer !== false && !props.unavailable;
  const editableNow = () => waiting() && canAnswerNow() && props.editable !== false;

  const finalValues = () => props.decidedValues ?? props.draft.values;
  const shownTo = () => (frozen() ? finalValues().to : to());
  const shownSubject = () => (frozen() ? (finalValues().subject ?? "") : subject());
  const shownBody = () => (frozen() ? finalValues().body : body());
  const mapped = (field: "to" | "subject" | "body") =>
    outgoingDraftMapsField(props.draft.binding, field);

  const currentValues = (): OutgoingDraftValues => ({
    to: mapped("to") ? to() : props.draft.values.to,
    subject: mapped("subject") ? subject() : undefined,
    body: mapped("body") ? body() : "",
  });
  const validation = () => validateOutgoingDraft(currentValues(), props.draft.kind);
  const errorText = (error: keyof typeof OUTGOING_DRAFT_ERROR_KEYS | null) =>
    editableNow() && error !== null && error !== undefined
      ? t(OUTGOING_DRAFT_ERROR_KEYS[error])
      : undefined;

  const copyValues = (): OutgoingDraftValues =>
    frozen() ? finalValues() : normalizeOutgoingDraftValues(currentValues());
  const copyText = () => outgoingDraftCopyText(copyValues());
  const copyLabel = () =>
    copyFeedback.state() === "copied"
      ? t("outgoingDraft.copied")
      : copyFeedback.state() === "failed"
        ? t("outgoingDraft.copyFailed")
        : t("outgoingDraft.copy");
  const copyIcon = () =>
    copyFeedback.state() === "copied"
      ? ("check" as const)
      : copyFeedback.state() === "failed"
        ? ("alert" as const)
        : ("copy" as const);

  const headline = () =>
    t("outgoingDraft.headline", {
      source: escapeControls(outgoingDraftSourceLabel(props.draft.source)),
    });
  const replyLink = () => safeReplyLink(props.draft);

  const status = () => {
    if (props.expired === true) {
      return {
        text: t("outgoingDraft.expired"),
        icon: "clock" as const,
        className: "approval__outcome approval__outcome--expired",
      };
    }
    if (props.decided === true) {
      return {
        text: t("outgoingDraft.sent"),
        icon: "check" as const,
        className: "approval__outcome outgoing-draft__outcome--sent",
      };
    }
    if (props.decided === false) {
      return {
        text: t("outgoingDraft.discarded"),
        icon: "x" as const,
        className: "approval__outcome approval__outcome--denied",
      };
    }
    return null;
  };

  const send = () => {
    if (frozen() || !canAnswerNow() || props.pending || !validation().valid) return;
    props.onSend?.(normalizeOutgoingDraftValues(currentValues()));
  };
  const decline = () => {
    if (frozen() || !canAnswerNow() || props.pending) return;
    props.onDecline?.();
  };

  const copyButton = () => (
    <Button
      variant="quiet"
      size="sm"
      icon={copyIcon()}
      onClick={() => void copyFeedback.copy(copyText())}
    >
      {copyLabel()}
    </Button>
  );

  return (
    <section
      class={`outgoing-draft${props.embedded ? " outgoing-draft--embedded" : ""}`}
      data-draft-kind={props.draft.kind}
      data-draft-state={
        frozen()
          ? props.expired
            ? "expired"
            : props.decided
              ? "approved"
              : "discarded"
          : "waiting"
      }
    >
      <Show when={!props.embedded}>
        <header class="approval__head">
          <Show when={props.botName}>
            {(name) => (
              <BotAvatar
                name={name()}
                picture={props.botPicture}
                state={waiting() ? "waiting" : "idle"}
                showDot={false}
                size="sm"
              />
            )}
          </Show>
          <div class="approval__head-text">
            <h2>{headline()}</h2>
            <Show when={props.subagentTitle}>
              {(title) => (
                <p class="approval__source">
                  {t("approval.subagent", { title: escapeControls(title()) })}
                </p>
              )}
            </Show>
          </div>
        </header>
      </Show>

      <div class="outgoing-draft__fields">
        <Field label={t("outgoingDraft.to")} error={errorText(validation().to)}>
          <Input
            name="outgoing_draft_to"
            type="text"
            inputmode={props.draft.kind === "email" ? "email" : "text"}
            autocomplete="off"
            spellcheck={false}
            value={shownTo()}
            readonly={!editableNow()}
            disabled={props.pending === true && editableNow()}
            placeholder={t(
              props.draft.kind === "email"
                ? "outgoingDraft.to.placeholder"
                : "outgoingDraft.to.placeholder.other",
            )}
            onInput={(event) => setTo(event.currentTarget.value)}
          />
        </Field>
        <Show when={mapped("subject")}>
          <Field label={t("outgoingDraft.subject")} error={errorText(validation().subject)}>
            <Input
              name="outgoing_draft_subject"
              type="text"
              autocomplete="off"
              value={shownSubject()}
              readonly={!editableNow()}
              disabled={props.pending === true && editableNow()}
              placeholder={t("outgoingDraft.subject.placeholder")}
              onInput={(event) => setSubject(event.currentTarget.value)}
            />
          </Field>
        </Show>
        <Show when={mapped("body")}>
          <Field label={t("outgoingDraft.body")} error={errorText(validation().body)}>
            <Textarea
              name="outgoing_draft_body"
              rows={6}
              class="outgoing-draft__body"
              value={shownBody()}
              readonly={!editableNow()}
              disabled={props.pending === true && editableNow()}
              placeholder={t("outgoingDraft.body.placeholder")}
              onInput={(event) => setBody(event.currentTarget.value)}
            />
          </Field>
        </Show>
      </div>

      <Show when={status()}>
        {(line) => (
          <p class={line().className} role="status">
            <Icon name={line().icon} size="sm" />
            {line().text}
          </p>
        )}
      </Show>
      <Show when={props.decided === true}>
        <p class="outgoing-draft__note">{t("outgoingDraft.sentNote")}</p>
      </Show>
      <Show when={props.expired === true}>
        <p class="outgoing-draft__note">{t("outgoingDraft.expiredNote")}</p>
      </Show>

      <Show
        when={waiting() && !canAnswerNow() && props.waitingName !== undefined && !props.unavailable}
      >
        <p class="outgoing-draft__note" role="status">
          {t("group.approval.waiting", { name: props.waitingName ?? "" })}
        </p>
      </Show>
      <Show when={props.unavailable}>
        <p class="outgoing-draft__note" role="status">
          {t("roster.noLongerAvailable")}
        </p>
      </Show>
      <Show
        when={
          waiting() &&
          canAnswerNow() &&
          !props.pending &&
          props.editable === false &&
          props.showOldServerHint === true
        }
      >
        <p class="outgoing-draft__note">{t("outgoingDraft.oldServer")}</p>
      </Show>

      <Show when={waiting() && canAnswerNow()}>
        <div class="approval__actions outgoing-draft__actions">
          <Button
            variant="primary"
            disabled={props.pending || !validation().valid}
            loading={props.pending === true}
            onClick={send}
          >
            {props.draft.kind === "post" ? t("outgoingDraft.publish") : t("outgoingDraft.send")}
          </Button>
          <Button variant="quiet" disabled={props.pending} onClick={decline}>
            {t("outgoingDraft.discard")}
          </Button>
          <Show when={props.onOpenConversation}>
            <Button
              variant="quiet"
              disabled={props.pending}
              onClick={() => props.onOpenConversation?.()}
            >
              {t("outgoingDraft.openConversation")}
            </Button>
          </Show>
          {copyButton()}
        </div>
      </Show>
      <Show when={frozen() && !props.unavailable}>
        <div class="approval__actions outgoing-draft__actions">
          {copyButton()}
          <Show when={props.decided === true && replyLink()}>
            {(link) => (
              <Button variant="link" href={link()} target="_blank" rel="noopener noreferrer">
                {t("outgoingDraft.openReply")}
              </Button>
            )}
          </Show>
        </div>
      </Show>
      <Show when={waiting() && !canAnswerNow() && !props.unavailable}>
        <div class="approval__actions outgoing-draft__actions">{copyButton()}</div>
      </Show>
    </section>
  );
}
