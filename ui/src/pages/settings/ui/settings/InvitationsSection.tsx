import { createEffect, For, Show } from "solid-js";
import { QrCode } from "@/shared/account";
import type { CreatedSpaceInvitation, SpaceInvitation } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { createCopyFeedback } from "@/shared/lib/copyFeedback";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { reachesOnlyLocally } from "../../model/reach";
import type { SettingsReadStatus } from "../../model/store";
import type { SectionProps } from "./SectionProps";
import SettingsAction from "./SettingsAction";
import type { createInvitationsSectionState } from "./sectionState";
import "./MembersSection.css";

const statusKeys = {
  pending: "settings.invitations.status.pending",
  used: "settings.invitations.status.used",
  expired: "settings.invitations.status.expired",
  revoked: "settings.invitations.status.revoked",
} as const;

export default function InvitationsSection(
  props: SectionProps & {
    state: ReturnType<typeof createInvitationsSectionState>;
    embedded?: boolean;
    invitations: SpaceInvitation[];
    status: SettingsReadStatus;
    busy: boolean;
    onRefresh: () => Promise<void>;
    onInvite: (label: string, maxUses?: number) => Promise<CreatedSpaceInvitation | null>;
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
    maxUses,
    setMaxUses,
    armedRevoke,
    setArmedRevoke,
  } = props.state;
  let inviteCode: HTMLElement | undefined;
  let labelInput: HTMLInputElement | undefined;
  const copyFeedback = createCopyFeedback({
    resetOnFail: false,
    fallbackElement: () => inviteCode,
    onResult: (outcome) => {
      props.onNote(outcome === "failed" ? "settings.people.copy.failed" : null);
    },
  });

  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) copyFeedback.reset();
    },
  );

  // The form opens from the header action; the first keystroke belongs to the
  // invitee's name, so focus lands there without an extra click.
  createEffect(
    () => composing(),
    (open) => {
      if (!open) return;
      queueMicrotask(() => labelInput?.focus());
    },
  );

  const createdLink = () => {
    const answer = created();
    if (answer === null || typeof answer.url !== "string" || answer.url === "") return null;
    if (
      !props.invitations.some(
        (known) => known.id === answer.invitation.id && known.status === "pending",
      )
    )
      return null;
    return answer.url;
  };
  const localReach = () => reachesOnlyLocally(location.hostname);
  const expiry = (invitation: SpaceInvitation) => {
    const iso = new Date(Math.floor(invitation.expires_at / 1_000)).toISOString();
    return `${dayLabel(iso, locale())} · ${timeOfDay(iso)}`;
  };
  const usesLabel = (invitation: SpaceInvitation) => {
    const cap = invitation.max_uses ?? 1;
    const used = invitation.use_count ?? 0;
    if (cap === 0) return t("settings.people.invite.usesUnlimited", { used });
    if (cap > 1) return t("settings.people.invite.usesCount", { used, max: cap });
    return null;
  };

  async function invite() {
    if (props.busy) return;
    setCreated(null);
    copyFeedback.reset();
    props.onNote(null);
    const answer = await props.onInvite(inviteLabel().trim(), maxUses());
    if (answer === null) return;
    setInviteLabel("");
    if (typeof answer.url !== "string" || answer.url === "") {
      props.onNote("settings.people.invite.again");
      return;
    }
    setCreated(answer);
  }

  async function copy() {
    const link = createdLink();
    if (link === null) return;
    await copyFeedback.copy(link);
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
      <section
        class={[
          props.embedded ? "settings-section__block" : "settings-section",
          "settings-invites",
        ].join(" ")}
        aria-label={t("settings.section.invitations")}
      >
        <SettingsAction>
          <button
            class={composing() ? "btn btn--quiet" : "btn btn--primary"}
            type="button"
            aria-label={
              composing() ? t("settings.people.invite.cancel") : t("settings.people.invite.action")
            }
            onClick={() => setComposing(!composing())}
          >
            <Icon name={composing() ? "x" : "plus"} size="sm" />
            <span class="settings-invites__action-label">
              {composing()
                ? t("settings.people.invite.cancel")
                : t("settings.people.invite.action")}
            </span>
          </button>
        </SettingsAction>
        <Show
          when={props.embedded}
          fallback={<h2 class="settings-section__title">{t("settings.section.invitations")}</h2>}
        >
          <h3 class="panel__subtitle settings-invites__heading">
            {t("settings.section.invitations")}
          </h3>
        </Show>
        <Show when={props.status === "error"}>
          <div class="settings-error-bar">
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

        <Show when={composing()}>
          <form
            class="settings-invite-form"
            onSubmit={(event) => {
              event.preventDefault();
              void invite();
            }}
          >
            <label class="field">
              <span class="field__label">{t("settings.people.invite.for")}</span>
              <input
                ref={labelInput}
                class="input"
                type="text"
                value={inviteLabel()}
                placeholder={t("settings.people.invite.placeholder")}
                onInput={(event) => setInviteLabel(event.currentTarget.value)}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("settings.people.invite.maxUses")}</span>
              <select
                class="input"
                value={String(maxUses())}
                disabled={props.busy}
                onChange={(event) => setMaxUses(Number(event.currentTarget.value))}
              >
                <option value="1">{t("settings.people.invite.maxUses.one")}</option>
                <option value="10">{t("settings.people.invite.maxUses.ten")}</option>
                <option value="50">{t("settings.people.invite.maxUses.fifty")}</option>
                <option value="0">{t("settings.people.invite.maxUses.unlimited")}</option>
              </select>
            </label>
            <button class="btn btn--primary" type="submit" disabled={props.busy}>
              <Icon name="plus" size="sm" />
              {props.busy ? t("common.working") : t("settings.people.invite")}
            </button>
            <span class="field__hint settings-invite-form__hint">
              {t("settings.people.invite.hint")}
            </span>
          </form>
        </Show>

        <Show when={createdLink()}>
          {(link) => (
            <section class="invite" aria-label={t("settings.people.invite.link")}>
              <div class="invite__details">
                <div class="field">
                  <span class="field__label">{t("settings.people.invite.link")}</span>
                  <code
                    ref={(element) => {
                      inviteCode = element;
                    }}
                    class="invite__link mono"
                    tabindex="0"
                  >
                    {link()}
                  </code>
                </div>
                <p class="panel__note">{t("settings.people.invite.once")}</p>
                <div class="invite__actions">
                  <button
                    class="btn btn--primary"
                    type="button"
                    disabled={copyFeedback.state() === "working"}
                    onClick={() => void copy()}
                  >
                    <Icon name={copyFeedback.state() === "copied" ? "check" : "copy"} size="sm" />
                    {copyFeedback.state() === "copied"
                      ? t("settings.people.copied")
                      : t("settings.people.copy")}
                  </button>
                  <span class="sr-only" role="status" aria-live="polite">
                    {copyFeedback.state() === "copied" ? t("settings.people.copied") : ""}
                  </span>
                </div>
              </div>
              <QrCode value={link()} label={t("settings.people.qr")} />
            </section>
          )}
        </Show>

        <Show when={props.invitations.length > 0}>
          <div class="rows">
            <For each={props.invitations}>
              {(invitation) => (
                <div class="row">
                  <span class="row__text">
                    <span class="row__name">
                      {invitation.label || t("settings.people.pending")}
                    </span>
                    <span class="row__meta">
                      {t(
                        invitation.status === "used" ||
                          invitation.status === "expired" ||
                          invitation.status === "revoked"
                          ? statusKeys[invitation.status]
                          : statusKeys.pending,
                      )}
                    </span>
                    <Show when={usesLabel(invitation)}>
                      {(usage) => <span class="row__meta">{usage()}</span>}
                    </Show>
                    <span class="row__meta">
                      {t("settings.people.pending.expires", { time: expiry(invitation) })}
                    </span>
                  </span>
                  <Show when={invitation.status === "pending"}>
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

        <Show when={localReach() && (composing() || createdLink() !== null)}>
          <p class="panel__note">{t("settings.people.invite.local")}</p>
        </Show>
      </section>
    </Show>
  );
}
