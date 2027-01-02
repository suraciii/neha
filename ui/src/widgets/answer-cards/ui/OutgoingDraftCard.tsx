import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, Show, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { BotPicture, OutgoingDraft, OutgoingDraftValues } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  type ApprovalNoticeKind,
  normalizeOutgoingDraftValues,
  OUTGOING_DRAFT_ERROR_KEYS,
  outgoingDraftCopyText,
  outgoingDraftMapsField,
  outgoingDraftSourceLabel,
  safeReplyLink,
  validateOutgoingDraft,
} from "@/shared/lib/chat";
import { cleanWorkTitle, escapeControls } from "@/shared/lib/format";
import Button from "@/shared/ui/Button";
import CopyButton from "@/shared/ui/CopyButton";
import { Field, Input, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import "./ApprovalCard.css";
import "./OutgoingDraftCard.css";
import ThreadSourceLink, { type ApprovalThreadSource } from "./ThreadSourceLink";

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
  // Offline: fields stay editable as a local draft and copy stays available,
  // while Send/Discard are disabled without a fake loading spinner.
  offline?: boolean;
  // Whether the fields may be edited. False keeps them read-only but still
  // lets the reader send the original draft or discard it.
  editable?: boolean;
  // Reports whether the Space still accepts edited values at call time, even
  // when no reactive update announced a capability change. Absent keeps the
  // `editable` prop as the only gate.
  editingAllowed?: () => boolean;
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
  // The source Thread a Group main-stream draft belongs to; absent elsewhere.
  threadSource?: ApprovalThreadSource;
  waitingName?: string;
  // The state line a waiting draft shows: L2 cover, L3 read-only, or none for
  // a direct (L1) reader. Undefined keeps the legacy waiting note.
  noticeKind?: ApprovalNoticeKind | null;
  headerAction?: JSX.Element;
  onSend?: (values: OutgoingDraftValues) => void;
  onDecline?: () => void;
  onOpenConversation?: () => void;
  initialValues?: Partial<OutgoingDraftValues>;
  onDraftChange?: (values: OutgoingDraftValues) => void;
  onTakeOver?: () => void;
}

// One editable outgoing draft: the User checks recipient, subject, and body,
// edits them in place, then sends or discards. An older Space keeps the
// fields read-only and sends the original draft. Once answered, the card
// freezes on the final values and can only be copied.
export default function OutgoingDraftCard(props: OutgoingDraftCardProps) {
  const mapped = (field: "to" | "subject" | "body") =>
    outgoingDraftMapsField(props.draft.binding, field);
  const seededValues = (
    draft: OutgoingDraft,
    initial: Partial<OutgoingDraftValues> | undefined,
  ): { to: string; subject: string; body: string } => {
    const mapsTo = outgoingDraftMapsField(draft.binding, "to");
    const mapsSubject = outgoingDraftMapsField(draft.binding, "subject");
    const mapsBody = outgoingDraftMapsField(draft.binding, "body");
    return {
      to: mapsTo && initial?.to !== undefined ? initial.to : draft.values.to,
      subject:
        mapsSubject && initial?.subject !== undefined
          ? initial.subject
          : (draft.values.subject ?? ""),
      body: mapsBody && initial?.body !== undefined ? initial.body : draft.values.body,
    };
  };
  const initial = untrack(() => seededValues(props.draft, props.initialValues));
  const [to, setTo] = createSignal(initial.to);
  const [subject, setSubject] = createSignal(initial.subject);
  const [body, setBody] = createSignal(initial.body);
  // Synchronous shadow values: SolidJS 2.0 defers signal commits across one
  // task, so the draft cache and a following field event in the same task must
  // read the value this event just produced, never the previous signal value.
  let localTo = initial.to;
  let localSubject = initial.subject;
  let localBody = initial.body;

  let shownCard = untrack(() => props.cardKey);
  createEffect(
    () => ({
      key: props.cardKey,
      values: props.draft.values,
      draft: props.draft,
      initial: props.initialValues,
    }),
    (next) => {
      if (next.key === undefined || next.key === shownCard) return;
      shownCard = next.key;
      const seeded = seededValues({ ...next.draft, values: next.values }, next.initial);
      localTo = seeded.to;
      localSubject = seeded.subject;
      localBody = seeded.body;
      setTo(localTo);
      setSubject(localSubject);
      setBody(localBody);
    },
  );

  const frozen = () => props.expired === true || props.decided === true || props.decided === false;
  const waiting = () => !frozen();
  const canAnswerNow = () => props.canAnswer !== false && !props.unavailable;
  const editingAllowedNow = () => props.editingAllowed?.() ?? true;
  const editableNow = () =>
    waiting() && canAnswerNow() && props.editable !== false && editingAllowedNow();
  const shownNotice = (): ApprovalNoticeKind | null => {
    if (!waiting() || props.waitingName === undefined || props.unavailable) return null;
    if (props.noticeKind !== undefined) {
      if (props.noticeKind === null) return null;
      if (props.noticeKind === "cover") return canAnswerNow() ? "cover" : null;
      return !canAnswerNow() ? props.noticeKind : null;
    }
    return canAnswerNow() ? null : "waiting";
  };
  const noticeText = (kind: ApprovalNoticeKind, name: string) => {
    if (kind === "cover") return t("group.approval.canCover", { name });
    if (kind === "owner") return t("group.approval.waitingOwner", { name });
    if (kind === "manager") return t("group.approval.waitingManager", { name });
    return t("group.approval.waiting", { name });
  };

  const finalValues = () => props.decidedValues ?? props.draft.values;
  const originalValues = (): OutgoingDraftValues => ({
    to: props.draft.values.to,
    subject: mapped("subject") ? (props.draft.values.subject ?? "") : undefined,
    body: props.draft.values.body,
  });
  const localValues = (): OutgoingDraftValues => ({
    to: mapped("to") ? to() : props.draft.values.to,
    subject: mapped("subject") ? subject() : undefined,
    body: mapped("body") ? body() : "",
  });
  const latestLocalValues = (): OutgoingDraftValues => ({
    to: mapped("to") ? localTo : props.draft.values.to,
    subject: mapped("subject") ? localSubject : undefined,
    body: mapped("body") ? localBody : "",
  });
  // What the card shows and sends. When the Space no longer accepts edits
  // (older capability or a read-only role change) the original draft is shown
  // and sent instead of leaving an unsubmitted edit looking like the payload.
  const displayedValues = (): OutgoingDraftValues => {
    if (frozen()) return finalValues();
    if (!editableNow()) return originalValues();
    return localValues();
  };
  const latestDisplayedValues = (): OutgoingDraftValues => {
    if (frozen()) return finalValues();
    if (!editableNow()) return originalValues();
    return latestLocalValues();
  };
  const shownTo = () => displayedValues().to;
  const shownSubject = () => displayedValues().subject ?? "";
  const shownBody = () => displayedValues().body;
  const hasLocalEdits = () => {
    const original = originalValues();
    return (
      (mapped("to") ? to() : original.to) !== original.to ||
      (mapped("subject") ? subject() : (original.subject ?? "")) !== (original.subject ?? "") ||
      (mapped("body") ? body() : original.body) !== original.body
    );
  };
  // Whether the last render showed the reader's local edits. A reactive
  // capability change redraws the original draft and clears this; a capability
  // change without a notification leaves it set until send() reconciles.
  let shownLocalEdits = false;
  createEffect(
    () => !frozen() && editableNow() && hasLocalEdits(),
    (shown) => {
      shownLocalEdits = shown;
    },
  );
  const resetToOriginal = () => {
    const original = originalValues();
    localTo = original.to;
    localSubject = original.subject ?? "";
    localBody = original.body;
    setTo(localTo);
    setSubject(localSubject);
    setBody(localBody);
    shownLocalEdits = false;
  };
  const commitEdit = (change: Partial<Pick<OutgoingDraftValues, "to" | "subject" | "body">>) => {
    props.onTakeOver?.();
    if (change.to !== undefined) {
      localTo = change.to;
      setTo(change.to);
    }
    if (change.subject !== undefined) {
      localSubject = change.subject;
      setSubject(change.subject);
    }
    if (change.body !== undefined) {
      localBody = change.body;
      setBody(change.body);
    }
    const next = latestLocalValues();
    props.onDraftChange?.(next);
  };
  const validateDraft = (values: OutgoingDraftValues) =>
    validateOutgoingDraft(values, props.draft.kind, {
      requireTo: mapped("to") || props.draft.kind !== "post",
    });
  const validation = () => validateDraft(displayedValues());
  const errorText = (error: keyof typeof OUTGOING_DRAFT_ERROR_KEYS | null) =>
    editableNow() && error !== null && error !== undefined
      ? t(OUTGOING_DRAFT_ERROR_KEYS[error])
      : undefined;

  const copyValues = (): OutgoingDraftValues =>
    frozen() ? finalValues() : normalizeOutgoingDraftValues(latestDisplayedValues());
  const copyText = () => outgoingDraftCopyText(copyValues());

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

  const offline = () => props.offline === true;
  const send = () => {
    if (frozen() || !canAnswerNow() || props.pending || offline()) return;
    const allowedNow = untrack(() => editingAllowedNow());
    if (!allowedNow && shownLocalEdits) {
      resetToOriginal();
      return;
    }
    const values = latestDisplayedValues();
    if (!validateDraft(values).valid) return;
    props.onSend?.(normalizeOutgoingDraftValues(values));
  };
  const decline = () => {
    if (frozen() || !canAnswerNow() || props.pending || offline()) return;
    props.onDecline?.();
  };

  const copyButton = () => (
    <CopyButton
      variant="quiet"
      size="md"
      value={copyText()}
      label={t("outgoingDraft.copy")}
      copiedLabel={t("outgoingDraft.copied")}
      failedLabel={t("outgoingDraft.copyFailed")}
    />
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
            <Show when={props.threadSource}>
              {(source) => <ThreadSourceLink source={source()} />}
            </Show>
            <Show when={cleanWorkTitle(props.subagentTitle)}>
              {(title) => (
                <p class="approval__source">
                  {t("approval.subagent", { title: escapeControls(title()) })}
                </p>
              )}
            </Show>
          </div>
          {props.headerAction}
        </header>
      </Show>

      <div class="outgoing-draft__fields">
        <Show when={mapped("to") || props.draft.kind !== "post"}>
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
              onInput={(event) => {
                commitEdit({ to: event.currentTarget.value });
              }}
            />
          </Field>
        </Show>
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
              onInput={(event) => {
                commitEdit({ subject: event.currentTarget.value });
              }}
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
              onInput={(event) => {
                commitEdit({ body: event.currentTarget.value });
              }}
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

      <Show when={shownNotice()}>
        {(kind) => (
          <p
            class={`request__notice${kind() === "cover" ? " request__notice--cover" : ""}`}
            role="status"
          >
            <Show when={kind() === "owner"}>
              <Icon name="lock" size="sm" />
            </Show>
            {noticeText(kind(), props.waitingName ?? "")}
          </p>
        )}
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
            disabled={props.pending || offline() || !validation().valid}
            loading={props.pending === true && !offline()}
            onClick={send}
          >
            {props.draft.kind === "post" ? t("outgoingDraft.publish") : t("outgoingDraft.send")}
          </Button>
          <Button variant="quiet" disabled={props.pending || offline()} onClick={decline}>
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
