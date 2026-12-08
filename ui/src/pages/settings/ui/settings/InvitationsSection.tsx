import { For, Show } from "solid-js";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { reachesOnlyLocally } from "../../model/reach";
import type {
  CreatedInvitationAnswer,
  SettingsReadStatus,
  SpaceInvitation,
} from "../../model/store";
import QrCode from "../QrCode";
import type { SectionProps } from "./SectionProps";
import type { createInvitationsSectionState } from "./sectionState";

export default function InvitationsSection(
  props: SectionProps & {
    state: ReturnType<typeof createInvitationsSectionState>;
    invitations: SpaceInvitation[];
    status: SettingsReadStatus;
    busy: boolean;
    /** Whether this Space belongs to a hosted deployment. */
    hosted: boolean;
    onRefresh: () => Promise<void>;
    onInvite: (label: string) => Promise<CreatedInvitationAnswer | null>;
    onRevokeInvitation: (invitation: string) => Promise<boolean>;
  },
) {
  const {
    created,
    setCreated,
    inviteLabel,
    setInviteLabel,
    copied,
    setCopied,
    armedRevoke,
    setArmedRevoke,
  } = props.state;
  // The invitation this page last made, with the secret it showed. The Space
  // answers a create once, so the page keeps the link only until a reload or
  // the next create replaces it.
  // The invitation whose revoke the Owner or an Admin armed with a first press.
  // Deleting an invitation changes who the Space admits, so it asks twice.
  // The one-time link the page last created. A second create replaces it, a
  // reload forgets it, and revoking or using that invitation takes it away.
  // Other pending invitations leave the link alone.
  const invitationStatus = (invitation: SpaceInvitation) => invitation.status ?? "pending";
  const isPending = (invitation: SpaceInvitation) => invitationStatus(invitation) === "pending";
  const statusLabel = (invitation: SpaceInvitation) =>
    t(`host.space_invitations.status.${invitationStatus(invitation)}` as MessageKey);
  const createdLink = () => {
    const answer = created();
    if (answer === null) return null;
    const current = props.invitations.find((known) => known.id === answer.invitation.id);
    if (!current || !isPending(current)) return null;
    // A Hosted Space's directory answers the root-origin link itself; a Local
    // Space answers the secret its own page turns into a link.
    if (typeof answer.url === "string" && answer.url !== "") return answer.url;
    if (typeof answer.secret !== "string") return null;
    return `${location.origin}/invite#${answer.secret}`;
  };
  // A Local Space's link reaches only the devices that can reach this machine.
  const localReach = () => !props.hosted && reachesOnlyLocally(location.hostname);
  // When the pending invitation stops working, in the reader's words. An
  // invitation lasts a week, so the day and the time are enough.
  const expiry = (invitation: SpaceInvitation) =>
    `${dayLabel(invitation.expires_at, locale())} · ${timeOfDay(invitation.expires_at)}`;

  async function invite() {
    if (props.busy) return;
    setCreated(null);
    setCopied(false);
    props.onNote(null);
    const answer = await props.onInvite(inviteLabel().trim());
    if (answer === null) return;
    setInviteLabel("");
    if (typeof answer.url !== "string" && typeof answer.secret !== "string") {
      // The Space answered from a recorded command, which keeps no secret; a
      // new link is the only way to show one.
      props.onNote("settings.people.invite.again");
      return;
    }
    setCreated(answer);
  }

  async function copy() {
    const link = createdLink();
    if (link === null) return;
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
    } catch {
      // A browser that refuses the clipboard still shows the link; the reader
      // selects it from the field.
      props.onNote("settings.people.copy.failed");
    }
  }

  async function revoke(invitation: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onRevokeInvitation(invitation)) {
      setArmedRevoke(null);
      props.onNote("settings.people.revoke.done");
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.invitations")}</h2>
        <p class="panel__note">{t("settings.invitations.hint")}</p>
        <Show when={props.status === "error"}>
          <div class="panel__foot panel__foot--end">
            <p class="panel__note">{t("settings.read.error")}</p>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.status === "loading"}
              onClick={() => void props.onRefresh()}
            >
              {t("common.retry")}
            </button>
          </div>
        </Show>
        <Show when={props.status === "idle" || props.status === "loading"}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={props.invitations.length > 0}>
          <div class="rows">
            <For each={props.invitations}>
              {(invitation) => (
                <div class="row">
                  <span class="row__text">
                    <span class="row__name">
                      {invitation.label ||
                        (isPending(invitation)
                          ? t("settings.people.pending")
                          : statusLabel(invitation))}
                    </span>
                    <span class="row__meta">
                      {isPending(invitation)
                        ? t("settings.people.pending.expires", { time: expiry(invitation) })
                        : statusLabel(invitation)}
                    </span>
                  </span>
                  <Show when={isPending(invitation)}>
                    <InlineConfirm
                      armed={armedRevoke() === invitation.id}
                      label={t("settings.people.revoke")}
                      confirmLabel={t("settings.people.revoke.armed")}
                      hint={t("settings.people.revoke.hint")}
                      disabled={props.busy}
                      onArm={() => setArmedRevoke(invitation.id)}
                      onCancel={() => setArmedRevoke(null)}
                      onConfirm={() => revoke(invitation.id)}
                    />
                  </Show>
                </div>
              )}
            </For>
          </div>
        </Show>
        <Show when={props.status === "ready" && props.invitations.length === 0}>
          <p class="rows__empty">{t("settings.invitations.empty")}</p>
        </Show>

        {/* The one answer a create gives: the link, the way to copy it,
            and the code a phone scans. It leaves on the next create or
            on a reload. */}
        <Show when={createdLink()}>
          {(link) => (
            <section class="invite" aria-label={t("settings.people.invite.link")}>
              <div class="invite__details">
                <div class="field">
                  <span class="field__label">{t("settings.people.invite.link")}</span>
                  {/* The whole link stays readable: it wraps rather
                      than scrolling out of view, and one press selects
                      it for a browser that refuses the clipboard. */}
                  <code class="invite__link mono">{link()}</code>
                </div>
                <p class="panel__note">{t("settings.people.invite.once")}</p>
                <p class="panel__note">{t("settings.people.invite.member")}</p>
                <div class="invite__actions">
                  <button class="btn btn--primary" type="button" onClick={() => void copy()}>
                    <Icon name="copy" size="sm" />
                    {copied() ? t("settings.people.copied") : t("settings.people.copy")}
                  </button>
                </div>
              </div>
              <QrCode value={link()} label={t("settings.people.qr")} />
            </section>
          )}
        </Show>

        <div class="panel__foot panel__foot--end">
          <label class="field">
            <span class="field__label">{t("settings.people.invite.for")}</span>
            <input
              class="input"
              type="text"
              value={inviteLabel()}
              placeholder={t("settings.people.invite.placeholder")}
              onInput={(event) => setInviteLabel(event.currentTarget.value)}
            />
            <span class="field__hint">{t("settings.people.invite.for.hint")}</span>
          </label>
          <button
            class="btn btn--primary"
            type="button"
            disabled={props.busy}
            onClick={() => void invite()}
          >
            <Icon name="plus" size="sm" />
            {props.busy ? t("common.working") : t("settings.people.invite")}
          </button>
        </div>
        <p class="panel__note">{t("settings.people.invite.hint")}</p>
        <Show when={localReach()}>
          <p class="panel__note">{t("settings.people.invite.local")}</p>
        </Show>
      </section>
    </Show>
  );
}
