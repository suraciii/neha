import { For, Show } from "solid-js";
import type { CreatedInvitation, Invitation } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import { reachesOnlyLocally } from "../../model/reach";
import QrCode from "../QrCode";
import type { SectionProps } from "./SectionProps";
import type { createInvitationsSectionState } from "./sectionState";

export default function InvitationsSection(
  props: SectionProps & {
    state: ReturnType<typeof createInvitationsSectionState>;
    invitations: Invitation[];
    busy: boolean;
    onInvite: (label: string) => Promise<CreatedInvitation | null>;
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
  const createdLink = () => {
    const answer = created();
    if (answer === null || typeof answer.secret !== "string") return null;
    if (!props.invitations.some((known) => known.id === answer.invitation.id)) return null;
    return `${location.origin}/invite#${answer.secret}`;
  };
  // A Local Space's link reaches only the devices that can reach this machine.
  const localReach = () => reachesOnlyLocally(location.hostname);
  // When the pending invitation stops working, in the reader's words. An
  // invitation lasts a week, so the day and the time are enough.
  const expiry = (invitation: Invitation) =>
    `${dayLabel(invitation.expires_at, locale())} · ${timeOfDay(invitation.expires_at)}`;

  async function invite() {
    if (props.busy) return;
    setCreated(null);
    setCopied(false);
    props.onNote(null);
    const answer = await props.onInvite(inviteLabel().trim());
    if (answer === null) return;
    setInviteLabel("");
    if (typeof answer.secret !== "string") {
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
    if (armedRevoke() !== invitation) {
      setArmedRevoke(invitation);
      return;
    }
    setArmedRevoke(null);
    props.onNote(null);
    if (await props.onRevokeInvitation(invitation)) props.onNote("settings.people.revoke.done");
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.invitations")}</h2>
        <p class="panel__note">{t("settings.invitations.hint")}</p>
        <For each={props.invitations}>
          {(invitation) => (
            <div class="row">
              <span class="row__text">
                <span class="row__name">{invitation.label || t("settings.people.pending")}</span>
                <span class="row__meta">
                  {t("settings.people.pending.expires", {
                    time: expiry(invitation),
                  })}
                </span>
              </span>
              <button
                class={`btn ${armedRevoke() === invitation.id ? "btn--danger" : "btn--quiet"}`}
                type="button"
                disabled={props.busy}
                onClick={() => void revoke(invitation.id)}
              >
                <Icon name="trash" size="sm" />
                {armedRevoke() === invitation.id
                  ? t("settings.people.revoke.armed")
                  : t("settings.people.revoke")}
              </button>
            </div>
          )}
        </For>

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
                <Show when={localReach()}>
                  <p class="panel__note">{t("settings.people.invite.local")}</p>
                </Show>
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
              placeholder={t("settings.people.invite.for")}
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
            {props.busy ? t("settings.people.invite.creating") : t("settings.people.invite")}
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
