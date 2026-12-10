import { createEffect, createSignal, For, Show } from "solid-js";
import { QrCode } from "@/shared/account";
import {
  type Account,
  api,
  type CreatedSpaceInvitation,
  type DeploymentConfig,
  type RegistrationMode,
  type SpaceInvitation,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { reachesOnlyLocally } from "../../model/reach";
import type { SettingsReadStatus } from "../../model/store";
import type { SectionProps } from "./SectionProps";
import type { createInvitationsSectionState } from "./sectionState";

const statusKeys = {
  pending: "settings.invitations.status.pending",
  used: "settings.invitations.status.used",
  expired: "settings.invitations.status.expired",
  revoked: "settings.invitations.status.revoked",
} as const;

export default function InvitationsSection(
  props: SectionProps & {
    state: ReturnType<typeof createInvitationsSectionState>;
    account?: Account;
    isOperator?: boolean;
    deployment?: DeploymentConfig | null;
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
    inviteLabel,
    setInviteLabel,
    maxUses,
    setMaxUses,
    copied,
    setCopied,
    armedRevoke,
    setArmedRevoke,
  } = props.state;
  const [admissionMode, setAdmissionMode] = createSignal<RegistrationMode>("invite_only");
  const [admissionLoaded, setAdmissionLoaded] = createSignal(false);
  const [admissionBusy, setAdmissionBusy] = createSignal(false);
  const [admissionError, setAdmissionError] = createSignal<string | null>(null);
  const canManageAdmission = () =>
    props.deployment?.address_mode === "single_origin" &&
    (props.isOperator ?? props.account?.role === "owner");

  createEffect(
    () => props.shown && canManageAdmission(),
    (active) => {
      if (!active) return;
      void api
        .adminAdmission()
        .then((settings) => {
          setAdmissionMode(settings.registration_mode);
          setAdmissionLoaded(true);
        })
        .catch(() => {
          setAdmissionLoaded(false);
        });
    },
  );

  async function saveAdmission(next: RegistrationMode) {
    if (admissionBusy()) return;
    setAdmissionBusy(true);
    setAdmissionError(null);
    props.onNote(null);
    try {
      const updated = await api.updateAdminAdmission({ registration_mode: next });
      setAdmissionMode(updated.registration_mode);
      props.onNote("host.admin.admission.saved");
    } catch {
      setAdmissionError(t("error.generic"));
    } finally {
      setAdmissionBusy(false);
    }
  }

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
  const createdMemberNote = () => {
    const cap = created()?.invitation.max_uses ?? 1;
    if (cap === 0) return t("settings.people.invite.memberUnlimited");
    if (cap > 1) return t("settings.people.invite.memberMulti", { max: cap });
    return t("settings.people.invite.member");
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
    setCopied(false);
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
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
    } catch {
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
        <Show when={canManageAdmission() && admissionLoaded()}>
          <div class="panel__form">
            <h3 class="panel__subtitle">{t("host.admin.admission.title")}</h3>
            <p class="panel__note">{t("host.admin.admission.hint")}</p>
            <div class="panel__foot panel__foot--end">
              <label class="field">
                <span class="field__label">{t("host.admin.admission.mode")}</span>
                <select
                  class="input"
                  value={admissionMode()}
                  disabled={admissionBusy()}
                  onChange={(event) =>
                    void saveAdmission(event.currentTarget.value as RegistrationMode)
                  }
                >
                  <option value="invite_only">{t("host.admin.admission.inviteOnly")}</option>
                  <option value="open">{t("host.admin.admission.open")}</option>
                </select>
              </label>
            </div>
            <Show when={admissionError()}>
              {(message) => (
                <p class="form__error" role="alert">
                  {message()}
                </p>
              )}
            </Show>
          </div>
        </Show>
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

        <Show when={createdLink()}>
          {(link) => (
            <section class="invite" aria-label={t("settings.people.invite.link")}>
              <div class="invite__details">
                <div class="field">
                  <span class="field__label">{t("settings.people.invite.link")}</span>
                  <code class="invite__link mono">{link()}</code>
                </div>
                <p class="panel__note">{t("settings.people.invite.once")}</p>
                <p class="panel__note">{createdMemberNote()}</p>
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
