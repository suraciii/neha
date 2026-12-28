import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import { QrCode } from "@/shared/account";
import type {
  CreatedSpaceInvitation,
  DeploymentConfig,
  SpaceInvitation,
  SpaceInvitationKind,
} from "@/shared/api";
import { api } from "@/shared/http";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import { createCopyFeedback, openShortcutLayer } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyableValue from "@/shared/ui/CopyableValue";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { reachesOnlyLocally } from "../../model/reach";
import type { SettingsReadStatus } from "../../model/store";
import type { SettingsSectionHead } from "../SettingsDialog";
import type { SectionProps } from "./SectionProps";
import type { createInvitationsSectionState } from "./sectionState";
import "./MembersSection.css";

// The Control Plane states whether the Deployment can deliver direct
// invitations. An N-1 server omits the field; the Space fails closed and keeps
// only the link mode it can still guarantee.
type InvitationDeployment = DeploymentConfig & { direct_invitations?: boolean };

// A pending link has no recipient: the note is the reader's own reminder. An
// unnamed link still needs a name, so the list numbers every invitation by
// when it was created. The number is an ordinal in the Space's history, never
// the invitation id, and it stays put as older links expire or are revoked.
function ordinalLabel(ordinal: number | undefined): string {
  return String(ordinal ?? 1).padStart(2, "0");
}

function normalized(value: string): string {
  return value.normalize("NFKC").toLowerCase().replace(/\s+/g, " ").trim();
}

// A newer Space names the kind; an older answer only has a recipient on a
// direct invitation, so the recipient is the fallback signal.
function invitationKind(invitation: SpaceInvitation): SpaceInvitationKind {
  if (invitation.kind === "direct" || invitation.kind === "link") return invitation.kind;
  return typeof invitation.recipient === "string" && invitation.recipient.trim() !== ""
    ? "direct"
    : "link";
}

// The status in the reader's words. Only a pending or declined direct
// invitation reaches the list, and a declined row keeps its state so the
// Admin sees that the recipient said no.
function statusLabel(status: string): string {
  switch (status) {
    case "declined":
      return t("settings.invitations.status.declined");
    case "expired":
      return t("settings.invitations.status.expired");
    case "revoked":
      return t("settings.invitations.status.revoked");
    case "used":
      return t("settings.invitations.status.used");
    case "pending":
      return t("settings.invitations.status.pending");
    default:
      return status;
  }
}

// Names are built from the whole link history, not only the pending rows the
// page shows: adding a newer link must not renumber the ones already shared.
// Two notes that differ only by case or by full-width characters collide after
// NFKC, so each colliding row also carries its ordinal. A direct invitation
// names its own recipient and never enters this numbering.
function invitationNames(invitationList: SpaceInvitation[], unnamed: string): Map<string, string> {
  const links = invitationList.filter((invitation) => invitationKind(invitation) === "link");
  const ordered = [...links].sort(
    (left, right) => left.created_at - right.created_at || left.id.localeCompare(right.id),
  );
  const ordinals = new Map<string, number>();
  ordered.forEach((invitation, index) => {
    ordinals.set(invitation.id, index + 1);
  });
  const pending = links.filter((invitation) => invitation.status === "pending");
  const bases = new Map<string, string>();
  for (const invitation of pending) {
    const label = invitation.label?.trim() ?? "";
    bases.set(
      invitation.id,
      label === "" ? `${unnamed} ${ordinalLabel(ordinals.get(invitation.id))}` : label,
    );
  }
  const names = new Map<string, string>();
  for (const invitation of pending) {
    let unique = bases.get(invitation.id) ?? "";
    const others = pending.filter((other) => other.id !== invitation.id);
    while (others.some((other) => normalized(bases.get(other.id) ?? "") === normalized(unique))) {
      unique = `${unique} · ${ordinalLabel(ordinals.get(invitation.id))}`;
    }
    names.set(invitation.id, unique);
  }
  return names;
}

export default function InvitationsSection(
  props: SectionProps & {
    state: ReturnType<typeof createInvitationsSectionState>;
    embedded?: boolean;
    onHead?: (head: SettingsSectionHead | null) => void;
    invitations: SpaceInvitation[];
    status: SettingsReadStatus;
    busy: boolean;
    deployment?: DeploymentConfig | null;
    spaceName?: string | null;
    onRefresh: () => Promise<void>;
    onInvite: (
      label: string,
      maxUses?: number,
      recipient?: string,
    ) => Promise<CreatedSpaceInvitation | null>;
    onRevokeInvitation: (invitation: string) => Promise<boolean>;
  },
) {
  const {
    created,
    setCreated,
    composing,
    setComposing,
    inviteLabel,
    setInviteLabel,
    inviteKind,
    setInviteKind,
    recipient,
    setRecipient,
    maxUses,
    setMaxUses,
    armedRevoke,
    setArmedRevoke,
  } = props.state;
  const noteId = createUniqueId();
  const usesId = createUniqueId();
  const recipientId = createUniqueId();
  const recipientHintId = createUniqueId();
  const [copyingId, setCopyingId] = createSignal<string | null>(null);
  const [copiedId, setCopiedId] = createSignal<string | null>(null);
  const rowCopyFeedback = createCopyFeedback();
  let labelInput: HTMLInputElement | undefined;
  let recipientInput: HTMLInputElement | undefined;
  let startButton: HTMLButtonElement | undefined;
  let doneButton: HTMLButtonElement | undefined;
  let resultRoot: HTMLElement | undefined;
  let resultOwnsFocus = false;
  let listRoot: HTMLElement | undefined;
  let revokeReturnIndex = 0;
  // Direct invitations need an explicit capability from the Deployment. An
  // N-1 answer that omits it keeps only the shareable link: offering a direct
  // mode the backend may refuse (Local, or Hosted without email verification)
  // would recreate the dead-end the capability exists to close.
  const deployment = () => props.deployment as InvitationDeployment | null | undefined;
  const directInvitations = () => deployment()?.direct_invitations === true;
  const effectiveKind = (): SpaceInvitationKind => (directInvitations() ? inviteKind() : "link");
  const space = () => props.spaceName?.trim() ?? "";

  // Leaving the Members section retires the one-time link and QR: returning
  // must show only the pending list.
  createEffect(
    () => ({
      shown: props.shown,
      hasCreated: created() !== null,
      hasArmedRevoke: armedRevoke() !== null,
      hasCopied: copiedId() !== null,
    }),
    (current) => {
      if (current.shown) return;
      if (current.hasCreated) setCreated(null);
      if (current.hasArmedRevoke) setArmedRevoke(null);
      if (current.hasCopied) setCopiedId(null);
      rowCopyFeedback.reset();
    },
  );

  // The form opens from the header action; the first keystroke belongs to the
  // reader's own note, or to the recipient when the direct mode is chosen.
  createEffect(
    () => (composing() ? effectiveKind() : null),
    (kind) => {
      if (kind === null) return;
      queueMicrotask(() => (kind === "direct" ? recipientInput : labelInput)?.focus());
    },
  );

  // Opening the form always starts at one person on a shareable link. The
  // draft survives a phone's Back, but a use limit or recipient chosen on an
  // earlier visit never carries over.
  createEffect(
    () => ({ shown: props.shown, composing: composing() }),
    (current) => {
      if (current.shown && current.composing) setMaxUses(1);
    },
  );

  // The one-time link and QR are the finished answer. Its explicit Done clears
  // them; until then nothing on this page replaces them with a new creation.
  createEffect(
    () => created(),
    (answer) => {
      if (answer === null) {
        resultOwnsFocus = false;
        return;
      }
      // The list update can unmount the result before the stale-answer effect
      // runs. Remember the last focus transition so that effect still knows
      // whether the disappearing result owned the keyboard.
      const trackFocus = () => {
        const active = document.activeElement;
        resultOwnsFocus =
          active === doneButton || (active !== null && resultRoot?.contains(active) === true);
      };
      document.addEventListener("focusin", trackFocus);
      trackFocus();
      queueMicrotask(() => doneButton?.focus());
      return () => document.removeEventListener("focusin", trackFocus);
    },
  );

  // Another Admin may revoke the link while it is on screen, or its last use
  // may land in the list. The secret is gone once the link is no longer
  // pending, so the answer folds back to the list instead of staying as a dead
  // link. A direct invitation folds back the same way once it leaves pending.
  createEffect(
    () => {
      const answer = created();
      if (answer === null || props.status !== "ready") return null;
      const stillPending = props.invitations.some(
        (known) => known.id === answer.invitation.id && known.status === "pending",
      );
      return stillPending ? null : answer.invitation.id;
    },
    (staleId) => {
      if (staleId === null) return;
      const returnFocus = resultOwnsFocus;
      setCreated(null);
      setArmedRevoke((current) => (current === staleId ? null : current));
      if (returnFocus) {
        const focusEntry = () => startButton?.focus();
        if (typeof requestAnimationFrame === "function") requestAnimationFrame(focusEntry);
        else setTimeout(focusEntry, 0);
      }
    },
  );

  const pending = () => props.invitations.filter((invitation) => invitation.status === "pending");
  // A declined direct invitation stays on the page so the Admin sees the
  // outcome; it offers no revoke because it can no longer admit anyone.
  const declined = () => props.invitations.filter((invitation) => invitation.status === "declined");
  const listed = () => [...pending(), ...declined()];
  const createdInvitation = () => {
    const answer = created();
    if (answer === null) return null;
    return (
      props.invitations.find((known) => known.id === answer.invitation.id) ?? answer.invitation
    );
  };
  const createdLink = () => {
    const answer = created();
    if (answer === null || typeof answer.url !== "string" || answer.url === "") return null;
    if (invitationKind(answer.invitation) === "direct") return null;
    if (
      !props.invitations.some(
        (known) => known.id === answer.invitation.id && known.status === "pending",
      )
    )
      return null;
    return answer.url;
  };
  const createdDirect = () => {
    const answer = created();
    if (answer === null) return null;
    const live = createdInvitation() ?? answer.invitation;
    return invitationKind(live) === "direct" ? live : null;
  };
  // The answer's own invitation may land before the list refreshes, so it
  // joins the naming pool until the list includes it.
  const namePool = () => {
    const answer = created();
    if (answer === null) return props.invitations;
    if (props.invitations.some((known) => known.id === answer.invitation.id))
      return props.invitations;
    return [...props.invitations, answer.invitation];
  };
  const names = createMemo(() => invitationNames(namePool(), t("settings.people.invite.unnamed")));
  const nameOf = (invitation: SpaceInvitation) => {
    if (invitationKind(invitation) === "direct") {
      const target = invitation.recipient?.trim() ?? "";
      if (target !== "") return target;
      const note = invitation.label?.trim() ?? "";
      if (note !== "") return note;
      return t("settings.people.invite.unnamed.recipient");
    }
    return (
      names().get(invitation.id) ??
      `${t("settings.people.invite.unnamed")} ${ordinalLabel(undefined)}`
    );
  };
  const expiry = (invitation: SpaceInvitation) => {
    const iso = new Date(Math.floor(invitation.expires_at / 1_000)).toISOString();
    return `${dayLabel(iso, locale())} · ${timeOfDay(iso)}`;
  };
  const usesLabel = (invitation: SpaceInvitation) => {
    const cap = invitation.max_uses ?? 1;
    const used = invitation.use_count ?? 0;
    if (cap === 0) return t("settings.people.invite.usesUnlimited", { used });
    if (cap > 1) return t("settings.people.invite.usesCount", { used, max: cap });
    return t("settings.people.invite.usesOne");
  };
  const linkMeta = (invitation: SpaceInvitation) =>
    `${usesLabel(invitation)} · ${t("settings.people.pending.expires", { time: expiry(invitation) })}`;
  const directMeta = (invitation: SpaceInvitation) => {
    const parts = [statusLabel(invitation.status)];
    const note = invitation.label?.trim() ?? "";
    if (note !== "") parts.push(note);
    if (invitation.status === "pending") {
      parts.push(t("settings.people.pending.expires", { time: expiry(invitation) }));
    }
    return parts.join(" · ");
  };
  const meta = (invitation: SpaceInvitation) =>
    invitationKind(invitation) === "direct" ? directMeta(invitation) : linkMeta(invitation);

  const localReach = () => reachesOnlyLocally(location.hostname);
  // The recipient field follows how this Deployment names a person: a Hosted
  // Space asks for an email address, a Local Space for a username.
  const asksForEmail = () => deployment()?.require_email !== false;
  const recipientLabel = () =>
    t(asksForEmail() ? "settings.people.invite.email" : "settings.people.invite.username");
  const recipientHint = () =>
    t(
      asksForEmail() ? "settings.people.invite.email.hint" : "settings.people.invite.username.hint",
    );
  const recipientPlaceholder = () =>
    t(
      asksForEmail()
        ? "settings.people.invite.email.placeholder"
        : "settings.people.invite.username.placeholder",
    );
  const recipientRequired = (): MessageKey =>
    asksForEmail()
      ? "settings.people.invite.email.required"
      : "settings.people.invite.username.required";
  const page = () => composing() || created() !== null;
  const heading = () => {
    if (composing()) return t("settings.people.invite.new");
    if (created() !== null) {
      return createdDirect() === null
        ? t("settings.people.invite.created")
        : t("settings.people.invite.sent.title");
    }
    if (pending().length > 0) return t("settings.invitations.active");
    return t("settings.section.invitations");
  };
  const hasContent = () =>
    page() ||
    listed().length > 0 ||
    props.status === "error" ||
    props.status === "idle" ||
    props.status === "loading";
  // The Local reach note explains a link, so it stays with the link mode and
  // the link answer only.
  const localLinkSurface = () =>
    composing() ? effectiveKind() === "link" : created() !== null && createdDirect() === null;

  function startComposing() {
    // Navigation stays available during a refresh. Only submission writes.
    props.onNote(null);
    setArmedRevoke(null);
    setInviteKind("link");
    setRecipient("");
    setMaxUses(1);
    setComposing(true);
  }

  function finish() {
    if (props.busy) return;
    setComposing(false);
    setInviteKind("link");
    setRecipient("");
    setMaxUses(1);
    setCreated(null);
    setArmedRevoke(null);
    props.onNote(null);
    queueMicrotask(() => startButton?.focus());
  }

  // Switching modes starts the other form empty: the two drafts never mix,
  // the previous answer and error leave the page, and a use limit belongs to
  // a link only.
  function chooseKind(next: SpaceInvitationKind) {
    if (!directInvitations() && next === "direct") return;
    if (effectiveKind() === next) return;
    setInviteKind(next);
    setRecipient("");
    setMaxUses(1);
    setCreated(null);
    props.onNote(null);
  }

  // The header action and the invitation page's head come from one declaration:
  // the Settings head paints whichever controls the page currently offers.
  const actionView = () => {
    if (created() !== null) {
      return (
        <Button
          ref={(element) => {
            doneButton = element;
          }}
          variant="primary"
          onClick={finish}
        >
          {t("settings.people.invite.done")}
        </Button>
      );
    }
    if (composing()) {
      return props.onHead ? undefined : (
        <Button onClick={finish}>{t("settings.people.invite.cancel")}</Button>
      );
    }
    return (
      <IconButton
        ref={(element) => {
          startButton = element;
        }}
        icon="plus"
        variant="primary"
        label={t("settings.people.invite.action")}
        onClick={startComposing}
      />
    );
  };
  const head = createMemo<SettingsSectionHead | null>(() => {
    if (!props.shown) return null;
    const action = actionView();
    return {
      ...(page()
        ? {
            title: heading(),
            backLabel: t("settings.people.invite.back"),
            onBack: finish,
            subpageDepth: 1 as const,
          }
        : {}),
      ...(action === undefined ? {} : { action }),
    };
  });
  createEffect(
    () => head(),
    (value) => {
      props.onHead?.(value);
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );
  createEffect(
    () => props.shown && !!props.onHead && page(),
    (open) => {
      if (!open) return;
      // Escape pops the layer before dispatch. During creation the result
      // still belongs to this page, so keep the next Escape here as well.
      const layer = {
        id: "invitation",
        close: () => {
          if (props.busy) release = openShortcutLayer(layer);
          else finish();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  async function invite() {
    if (props.busy) return;
    props.onNote(null);
    const note = inviteLabel().trim();
    if (effectiveKind() === "direct") {
      const target = recipient().trim();
      if (target === "") {
        props.onNote(recipientRequired());
        return;
      }
      const answer = await props.onInvite(note, undefined, target);
      if (answer === null) return;
      setInviteLabel("");
      setRecipient("");
      // A direct invitation carries no secret link; its answer is the sent
      // confirmation, so the live recipient is kept on the answer.
      setCreated({
        ...answer,
        invitation: {
          ...answer.invitation,
          kind: "direct",
          recipient: answer.invitation.recipient ?? target,
        },
      });
      setComposing(false);
      return;
    }
    const answer = await props.onInvite(note, maxUses());
    if (answer === null) return;
    setInviteLabel("");
    setMaxUses(1);
    if (typeof answer.url !== "string" || answer.url === "") {
      props.onNote("settings.people.invite.again");
      return;
    }
    // The form closes as the one-time answer appears: one create, one answer.
    // Another create needs an explicit Done first.
    setComposing(false);
    setCreated(answer);
  }

  async function revoke(invitation: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onRevokeInvitation(invitation)) {
      setArmedRevoke(null);
      if (created()?.invitation.id === invitation) {
        setCreated(null);
      }
      props.onNote("settings.people.revoke.done");
    }
  }

  function armListRevoke(invitation: string) {
    revokeReturnIndex = Math.max(
      0,
      listed().findIndex((known) => known.id === invitation),
    );
    setArmedRevoke(invitation);
  }

  async function copyPendingLink(invitationId: string) {
    if (props.busy || copyingId() !== null) return;
    props.onNote(null);
    setCopyingId(invitationId);
    try {
      const answer = await api.spaceInvitationUrl(invitationId);
      if (!props.shown) return;
      const url = typeof answer?.url === "string" ? answer.url.trim() : "";
      if (url === "") throw new Error("missing invitation url");
      const outcome = await rowCopyFeedback.copy(url);
      if (!props.shown) return;
      if (outcome === "copied") {
        setCopiedId(invitationId);
      } else if (outcome === "failed") {
        setCopiedId(null);
        props.onNote("settings.people.copy.pendingFailed");
      }
    } catch {
      setCopiedId(null);
      if (props.shown) props.onNote("settings.people.copy.pendingFailed");
    } finally {
      setCopyingId((current) => (current === invitationId ? null : current));
    }
  }

  // A removed row gives up the keyboard. Prefer the next remaining revoke
  // trigger, then the previous one, and finally the stable invitation entry.
  function nextRevokeTrigger(): HTMLElement | null {
    const rows = Array.from(listRoot?.querySelectorAll<HTMLElement>(".row.settings-invite") ?? []);
    const ordered = [
      ...rows.slice(revokeReturnIndex),
      ...rows.slice(0, revokeReturnIndex).reverse(),
    ];
    for (const row of ordered) {
      const buttons = row.querySelectorAll<HTMLButtonElement>("button");
      const trigger = buttons[buttons.length - 1];
      if (trigger?.isConnected && !trigger.disabled) return trigger;
    }
    return startButton ?? null;
  }

  return (
    <Show when={props.shown}>
      <Show when={!props.onHead}>
        <div class="settings-invites__head-action">{actionView()}</div>
      </Show>

      <Show when={hasContent()}>
        <section
          class={[
            props.embedded ? "settings-section__block" : "settings-section",
            "settings-invites",
            page() ? "settings-invites--page" : "",
          ]
            .filter(Boolean)
            .join(" ")}
          aria-label={t("settings.section.invitations")}
        >
          <Show
            when={props.embedded}
            fallback={<h2 class="settings-section__title">{heading()}</h2>}
          >
            <Show when={!page() || !props.onHead}>
              <h3 class="panel__subtitle settings-invites__heading">{heading()}</h3>
            </Show>
          </Show>

          <Show when={page() && space()}>
            <div class="settings-invites__space">
              <span class="settings-invites__space-mark" aria-hidden="true">
                <Icon name="grid" size="md" />
              </span>
              <span class="row__text">
                <span class="row__name">{space()}</span>
                <span class="row__meta">{t("settings.people.invite.join")}</span>
              </span>
            </div>
          </Show>

          <Show when={props.status === "error"}>
            <Banner
              tone="error"
              retryLabel={t("common.retry")}
              retryDisabled={props.status === "loading"}
              onRetry={() => void props.onRefresh()}
            >
              {t("settings.read.error")}
            </Banner>
          </Show>
          <Show when={props.status === "idle" || props.status === "loading"}>
            <p class="rows__empty" role="status">
              {t("common.loading")}
            </p>
          </Show>

          <Show when={composing()}>
            <form
              class="settings-invite-form"
              onSubmit={(event) => {
                event.preventDefault();
                void invite();
              }}
            >
              <Show when={directInvitations()}>
                <Field label={t("settings.people.invite.mode")}>
                  <SegmentedControl<SpaceInvitationKind>
                    label={t("settings.people.invite.mode")}
                    value={effectiveKind()}
                    disabled={props.busy}
                    items={[
                      { value: "link", label: t("settings.people.invite.mode.link") },
                      {
                        value: "direct",
                        label: t(
                          asksForEmail()
                            ? "settings.people.invite.mode.email"
                            : "settings.people.invite.mode.username",
                        ),
                      },
                    ]}
                    onChange={chooseKind}
                  />
                </Field>
              </Show>
              <Show when={effectiveKind() === "direct"}>
                <Field
                  label={recipientLabel()}
                  forId={recipientId}
                  hint={recipientHint()}
                  hintId={recipientHintId}
                >
                  <Input
                    id={recipientId}
                    name="invite_recipient"
                    type={asksForEmail() ? "email" : "text"}
                    ariaDescribedBy={recipientHintId}
                    ref={(element) => {
                      recipientInput = element;
                    }}
                    value={recipient()}
                    placeholder={recipientPlaceholder()}
                    autocomplete="off"
                    autocapitalize="off"
                    spellcheck={false}
                    disabled={props.busy}
                    onInput={(event) => setRecipient(event.currentTarget.value)}
                  />
                </Field>
              </Show>
              <Field label={t("settings.people.invite.note")} forId={noteId}>
                <Input
                  id={noteId}
                  name="invite_note"
                  ref={(element) => {
                    labelInput = element;
                  }}
                  value={inviteLabel()}
                  placeholder={t("settings.people.invite.placeholder")}
                  autocomplete="off"
                  disabled={props.busy}
                  onInput={(event) => setInviteLabel(event.currentTarget.value)}
                />
              </Field>
              <Show when={effectiveKind() === "link"}>
                <Field label={t("settings.people.invite.maxUses")} forId={usesId}>
                  <Select
                    id={usesId}
                    name="invite_max_uses"
                    value={String(maxUses())}
                    disabled={props.busy}
                    onChange={(event) => setMaxUses(Number(event.currentTarget.value))}
                  >
                    <option value="1">{t("settings.people.invite.maxUses.one")}</option>
                    <option value="10">{t("settings.people.invite.maxUses.ten")}</option>
                    <option value="50">{t("settings.people.invite.maxUses.fifty")}</option>
                    <option value="0">{t("settings.people.invite.maxUses.unlimited")}</option>
                  </Select>
                </Field>
              </Show>
              <Button type="submit" variant="primary" disabled={props.busy}>
                {props.busy ? t("common.working") : t("settings.people.invite")}
              </Button>
            </form>
          </Show>

          <Show when={createdLink()}>
            {(link) => (
              <Show when={createdInvitation()}>
                {(known) => (
                  <section
                    class="invite"
                    aria-label={t("settings.people.invite.created")}
                    ref={(element) => (resultRoot = element)}
                  >
                    <div class="invite__details">
                      <div class="settings-invites__result-head">
                        <span class="settings-invites__result-icon">
                          <Icon name="link" size="md" />
                        </span>
                        <span class="row__text">
                          <span class="row__name">{nameOf(known())}</span>
                          <span class="row__meta">{meta(known())}</span>
                        </span>
                      </div>
                      <p class="panel__note">{t("settings.people.invite.once")}</p>
                      <Field label={t("settings.people.invite.link")}>
                        <CopyableValue
                          value={link()}
                          valueClass="invite__link"
                          copyLabel={t("settings.people.copy")}
                          copiedLabel={t("settings.people.copied")}
                          failedLabel={t("settings.people.copy.failed")}
                          onResult={(outcome) =>
                            props.onNote(
                              outcome === "failed" ? "settings.people.copy.failed" : null,
                            )
                          }
                        />
                      </Field>
                      <div class="invite__actions">
                        <InlineConfirm
                          armed={armedRevoke() === known().id}
                          label={t("settings.people.invite.revoke")}
                          actionVariant="ghost"
                          ariaLabel={t("settings.people.revoke.named", {
                            name: nameOf(known()),
                          })}
                          confirmLabel={t("settings.people.revoke.armed")}
                          hint={t("settings.people.revoke.named.hint", {
                            name: nameOf(known()),
                          })}
                          disabled={props.busy}
                          onArm={() => setArmedRevoke(known().id)}
                          onCancel={() => setArmedRevoke(null)}
                          onConfirm={() => revoke(known().id)}
                          fallback={() => startButton}
                        />
                      </div>
                    </div>
                    <QrCode value={link()} label={t("settings.people.qr")} />
                  </section>
                )}
              </Show>
            )}
          </Show>

          <Show when={createdDirect()}>
            {(invitation) => (
              <section
                class="invite"
                aria-label={t("settings.people.invite.sent.title")}
                ref={(element) => (resultRoot = element)}
              >
                <div class="invite__details">
                  <div class="settings-invites__result-head">
                    <span class="settings-invites__result-icon">
                      <Icon name="send" size="md" />
                    </span>
                    <span class="row__text">
                      <span class="row__name">{nameOf(invitation())}</span>
                      <span class="row__meta">{directMeta(invitation())}</span>
                    </span>
                  </div>
                  <p class="panel__note">
                    {t("settings.people.invite.sent", { recipient: nameOf(invitation()) })}
                  </p>
                  <p class="panel__note">{t("settings.people.invite.sent.hint")}</p>
                </div>
              </section>
            )}
          </Show>

          <Show when={!composing() && created() === null && listed().length > 0}>
            <div class="rows" ref={(element) => (listRoot = element)}>
              <For each={listed()}>
                {(invitation) => {
                  const direct = () => invitationKind(invitation) === "direct";
                  const name = () => nameOf(invitation);
                  return (
                    <div class="row settings-invite">
                      <span class="settings-invites__row-icon">
                        <Icon name={direct() ? "send" : "link"} size="sm" />
                      </span>
                      <span class="row__text">
                        <span class="row__name">{name()}</span>
                        <span class="row__meta">{meta(invitation)}</span>
                      </span>
                      <Show when={invitation.status === "pending"}>
                        <div class="settings-invites__row-actions">
                          <Show when={!direct() && armedRevoke() !== invitation.id}>
                            <IconButton
                              icon={
                                copiedId() === invitation.id && rowCopyFeedback.state() === "copied"
                                  ? "check"
                                  : "copy"
                              }
                              variant="quiet"
                              label={
                                copiedId() === invitation.id && rowCopyFeedback.state() === "copied"
                                  ? t("settings.people.copied")
                                  : t("settings.people.copy.named", { name: name() })
                              }
                              loading={copyingId() === invitation.id}
                              disabled={props.busy || copyingId() !== null}
                              onClick={() => void copyPendingLink(invitation.id)}
                            />
                          </Show>
                          <InlineConfirm
                            armed={armedRevoke() === invitation.id}
                            label={t("settings.people.revoke")}
                            actionVariant="ghost"
                            ariaLabel={t("settings.people.revoke.named", { name: name() })}
                            confirmLabel={t("settings.people.revoke.armed")}
                            hint={
                              direct()
                                ? t("settings.people.revoke.direct.hint", { name: name() })
                                : t("settings.people.revoke.named.hint", { name: name() })
                            }
                            disabled={props.busy}
                            onArm={() => armListRevoke(invitation.id)}
                            onCancel={() => setArmedRevoke(null)}
                            onConfirm={() => revoke(invitation.id)}
                            fallback={nextRevokeTrigger}
                          />
                        </div>
                      </Show>
                    </div>
                  );
                }}
              </For>
            </div>
          </Show>

          <Show when={localReach() && localLinkSurface()}>
            <p class="panel__note">{t("settings.people.invite.local")}</p>
          </Show>
        </section>
      </Show>
    </Show>
  );
}
