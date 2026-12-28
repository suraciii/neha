import { createEffect, createMemo, createSignal, onCleanup, Show } from "solid-js";
import type { Card, SpaceInvitation } from "@/shared/api";
import { ApiError, api } from "@/shared/http";

import { locale, t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import { createCopyFeedback } from "@/shared/lib/interaction";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { invitationCardReference } from "./invitationCardReference";
import "./InvitationCard.css";

export interface InvitationCardProps {
  card: Card;
  // Moves when the record reports an invitation change, so the card reads its
  // live status again.
  peopleEvents?: number;
}

function statusLabel(status: string): string {
  switch (status) {
    case "pending":
      return t("chat.invitation.status.pending");
    case "used":
      return t("chat.invitation.status.used");
    case "expired":
      return t("chat.invitation.status.expired");
    case "revoked":
      return t("chat.invitation.status.revoked");
    case "declined":
      return t("chat.invitation.status.declined");
    default:
      return t("chat.invitation.status.unknown");
  }
}

// One invitation Card: the container it lands on, its expiry and use cap, and
// the live status the Space reports. The link itself never enters the Record
// or this Card's text; a manager fetches it only to write it to the clipboard.
export default function InvitationCard(props: InvitationCardProps) {
  const reference = createMemo(() => invitationCardReference(props.card));
  const [invitation, setInvitation] = createSignal<SpaceInvitation | null>(null);
  const [unavailable, setUnavailable] = createSignal(false);
  const [copying, setCopying] = createSignal(false);
  const [revoking, setRevoking] = createSignal(false);
  const [armed, setArmed] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const copyFeedback = createCopyFeedback();
  let generation = 0;
  let disposed = false;
  let latest: SpaceInvitation | null = null;
  let activeId: string | null = null;
  let inFlightId: string | null = null;
  // A refresh asked for while one read is in flight coalesces into exactly one
  // follow-up after that read settles, so repeated events cannot drop a change
  // or cause a request storm.
  let followUpRefresh = false;

  function adopt(next: SpaceInvitation | null): void {
    latest = next;
    setInvitation(next);
  }

  // Drop the answer of a read that was already in flight when a local write
  // changed the state, so an older pending status cannot overwrite it.
  function invalidateRead(): void {
    generation += 1;
  }

  async function loadStatus(invitationId: string, current: number): Promise<void> {
    try {
      const answer: unknown = await api.spaceInvitationStatus(invitationId);
      if (disposed || current !== generation || activeId !== invitationId) return;
      if (answer === null || typeof answer !== "object" || Array.isArray(answer)) {
        adopt(null);
        setUnavailable(true);
        return;
      }
      adopt(answer as SpaceInvitation);
      setUnavailable(false);
    } catch (reason) {
      if (disposed || current !== generation || activeId !== invitationId) return;
      const gone = reason instanceof ApiError && (reason.status === 404 || reason.status === 403);
      if (gone || latest === null) {
        adopt(null);
        setUnavailable(true);
      }
    } finally {
      if (inFlightId === invitationId) {
        inFlightId = null;
        if (followUpRefresh) {
          followUpRefresh = false;
          if (!disposed && activeId !== null) refresh(activeId);
        }
      }
    }
  }

  function refresh(invitationId: string): void {
    if (disposed || invitationId !== activeId) return;
    if (inFlightId === invitationId) {
      followUpRefresh = true;
      return;
    }
    inFlightId = invitationId;
    const current = ++generation;
    void loadStatus(invitationId, current);
  }

  createEffect(
    () => [reference()?.invitation_id ?? null, props.peopleEvents ?? 0] as const,
    ([id]) => {
      if (id !== activeId) {
        activeId = id;
        generation += 1;
        inFlightId = null;
        followUpRefresh = false;
        latest = null;
        setInvitation(null);
        setUnavailable(false);
        setActionError(null);
        setArmed(false);
        setCopying(false);
        setRevoking(false);
        copyFeedback.reset();
      }
      if (id === null) return;
      refresh(id);
    },
  );

  onCleanup(() => {
    disposed = true;
    generation += 1;
    inFlightId = null;
    followUpRefresh = false;
  });

  const status = () => invitation()?.status ?? null;
  const pending = () => status() === "pending";
  const canManage = () => invitation()?.can_manage === true;

  function title(): string {
    const ref = reference();
    if (ref === null) return "";
    if (ref.landing_kind === "board") {
      const title = ref.landing_title?.trim() ?? "";
      return title === ""
        ? t("chat.invitation.title.boardUntitled")
        : t("chat.invitation.title.board", { title });
    }
    if (ref.landing_kind === "group") {
      const title = ref.landing_title?.trim() ?? "";
      return title === ""
        ? t("chat.invitation.title.groupUntitled")
        : t("chat.invitation.title.group", { title });
    }
    if (ref.landing_kind === "bot") {
      const title = ref.landing_title?.trim() ?? "";
      return title === ""
        ? t("chat.invitation.title.botUntitled")
        : t("chat.invitation.title.bot", { title });
    }
    const label = ref.label?.trim() ?? "";
    return label === ""
      ? t("chat.invitation.title.space")
      : t("chat.invitation.title.spaceLabel", { label });
  }

  function usesLabel(): string {
    const max = invitation()?.max_uses ?? reference()?.max_uses ?? 1;
    if (max === 0) return t("chat.invitation.uses.unlimited");
    if (max === 1) return t("chat.invitation.uses.one");
    return t("chat.invitation.uses.count", { count: max });
  }

  function expiresLabel(): string | null {
    const expires = invitation()?.expires_at ?? reference()?.expires_at;
    if (typeof expires !== "number" || !Number.isFinite(expires)) return null;
    const iso = new Date(Math.floor(expires / 1_000)).toISOString();
    const time = dateTimeLabel(iso, locale());
    return time === "" ? null : t("chat.invitation.expires", { time });
  }

  function meta(): string {
    const ref = reference();
    const parts: string[] = [];
    if (ref?.landing_kind !== undefined) {
      const label = ref.label?.trim() ?? "";
      if (label !== "") parts.push(label);
    }
    parts.push(usesLabel());
    const expires = expiresLabel();
    if (expires !== null) parts.push(expires);
    return parts.join(" · ");
  }

  async function copyLink(): Promise<void> {
    const named = reference();
    if (named === null || copying() || revoking()) return;
    const id = named.invitation_id;
    setCopying(true);
    setActionError(null);
    try {
      const answer = await api.spaceInvitationUrl(id);
      const url = typeof answer?.url === "string" ? answer.url.trim() : "";
      if (url === "") throw new Error("missing invitation url");
      const outcome = await copyFeedback.copy(url);
      if (outcome === "failed" && !disposed && activeId === id) {
        setActionError(t("chat.invitation.copyFailed"));
      }
    } catch {
      if (!disposed && activeId === id) {
        setActionError(t("chat.invitation.copyFailed"));
        refresh(id);
      }
    } finally {
      if (!disposed && activeId === id) setCopying(false);
    }
  }

  async function revoke(): Promise<void> {
    const named = reference();
    if (named === null || revoking()) return;
    const id = named.invitation_id;
    setRevoking(true);
    setActionError(null);
    try {
      await api.revokeSpaceInvitation(id);
      if (!disposed && activeId === id) {
        setArmed(false);
        adopt(latest === null ? null : { ...latest, status: "revoked", can_manage: false });
        invalidateRead();
        refresh(id);
      }
    } catch {
      if (!disposed && activeId === id) {
        setArmed(false);
        setActionError(t("chat.invitation.revokeFailed"));
        refresh(id);
      }
    } finally {
      if (!disposed && activeId === id) setRevoking(false);
    }
  }

  const copyLabel = () => {
    if (copying()) return t("chat.invitation.copying");
    if (copyFeedback.state() === "copied") return t("chat.invitation.copied");
    return t("chat.invitation.copy");
  };

  return (
    <Show when={reference()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(named) => (
        <article class="invitation-card" data-invitation={named().invitation_id} tabindex={-1}>
          <Show
            when={!unavailable()}
            fallback={
              <p class="invitation-card__notice" role="status">
                <Icon name="alert" size="sm" />
                <span>{t("chat.invitation.unavailable")}</span>
              </p>
            }
          >
            <div class="invitation-card__row">
              <span class="invitation-card__icon" aria-hidden="true">
                <Icon name="link" size="sm" />
              </span>
              <div class="invitation-card__summary">
                <h2 class="invitation-card__title">{title()}</h2>
                <Show when={meta() !== ""}>
                  <p class="invitation-card__meta">{meta()}</p>
                </Show>
              </div>
              <Show when={status() !== null}>
                <span class="invitation-card__status" role="status" data-status={status() ?? ""}>
                  {statusLabel(status() ?? "")}
                </span>
              </Show>
            </div>
            <Show when={pending() && canManage()}>
              <div class="invitation-card__actions">
                <IconButton
                  variant="quiet"
                  size="md"
                  class="invitation-card__copy"
                  icon={
                    copyFeedback.state() === "copied"
                      ? "check"
                      : copyFeedback.state() === "failed"
                        ? "alert"
                        : "copy"
                  }
                  label={copyLabel()}
                  loading={copying()}
                  disabled={copying() || revoking()}
                  data-state={copyFeedback.state()}
                  onClick={() => void copyLink()}
                />
                <InlineConfirm
                  armed={armed()}
                  label={t("chat.invitation.revoke")}
                  confirmLabel={t("chat.invitation.revokeConfirm")}
                  hint={t("chat.invitation.revokeHint")}
                  disabled={copying() || revoking()}
                  working={revoking()}
                  onArm={() => setArmed(true)}
                  onCancel={() => setArmed(false)}
                  onConfirm={revoke}
                />
                <span class="sr-only" role="status" aria-live="polite">
                  {copyFeedback.state() === "copied" ? t("chat.invitation.copied") : ""}
                </span>
              </div>
            </Show>
            <Show when={actionError()}>
              {(message) => (
                <p class="invitation-card__notice" role="alert">
                  {message()}
                </p>
              )}
            </Show>
          </Show>
        </article>
      )}
    </Show>
  );
}
