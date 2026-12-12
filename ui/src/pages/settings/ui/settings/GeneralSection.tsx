import { createEffect, createSignal, Show } from "solid-js";
import {
  type Account,
  api,
  type DeploymentConfig,
  isLocalDeployment,
  type RegistrationMode,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import CheckRow from "@/shared/ui/CheckRow";
import DetailRow from "@/shared/ui/DetailRow";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { SettingsReadStatus } from "../../model/store";
import type { createMembersSectionState } from "./sectionState";

export default function GeneralSection(props: {
  state: ReturnType<typeof createMembersSectionState>;
  shown: boolean;
  account?: Account;
  isOperator?: boolean;
  deployment?: DeploymentConfig | null;
  multiMember?: boolean;
  welcomeBot: boolean;
  standingWorkPaused: boolean;
  allowPersonalProviders?: boolean;
  loaded: boolean;
  status: SettingsReadStatus;
  canManage: boolean;
  busy: boolean;
  onRefresh: () => Promise<void>;
  onWelcomeBot: (value: boolean) => Promise<boolean>;
  onStandingWorkPaused: (value: boolean) => Promise<boolean>;
  onAllowPersonalProviders?: (value: boolean) => Promise<boolean>;
  onNote?: (note: MessageKey | null) => void;
}) {
  const { welcomeWanted, setWelcomeWanted } = props.state;
  const welcomeOn = () => welcomeWanted() ?? props.welcomeBot;
  const personalAllowed = () => props.allowPersonalProviders ?? true;
  const [admissionMode, setAdmissionMode] = createSignal<RegistrationMode>("invite_only");
  const [admissionLoaded, setAdmissionLoaded] = createSignal(false);
  const [admissionBusy, setAdmissionBusy] = createSignal(false);
  const [admissionError, setAdmissionError] = createSignal<string | null>(null);
  const localDeployment = () => isLocalDeployment(props.deployment);
  const showMultiMemberPolicies = () => !localDeployment() || props.multiMember === true;
  const canManageAdmission = () =>
    props.deployment?.address_mode === "single_origin" &&
    !localDeployment() &&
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
    props.onNote?.(null);
    try {
      const updated = await api.updateAdminAdmission({ registration_mode: next });
      setAdmissionMode(updated.registration_mode);
      props.onNote?.("host.admin.admission.saved");
    } catch {
      setAdmissionError(t("error.generic"));
    } finally {
      setAdmissionBusy(false);
    }
  }

  async function chooseWelcomeBot(value: boolean) {
    setWelcomeWanted(value);
    await props.onWelcomeBot(value);
    setWelcomeWanted(null);
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.general")}</h2>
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

        <div class="rows">
          <Show when={showMultiMemberPolicies()}>
            <CheckRow
              label={t("settings.people.firstBot")}
              note={t("settings.people.firstBot.hint")}
              name="welcome_bot"
              checked={welcomeOn()}
              status={
                props.loaded
                  ? welcomeOn()
                    ? t("settings.general.state.on")
                    : t("settings.general.state.off")
                  : props.status === "error"
                    ? ""
                    : t("common.loading")
              }
              disabled={props.busy}
              onChange={
                props.loaded && props.status === "ready" && props.canManage
                  ? chooseWelcomeBot
                  : undefined
              }
            />
          </Show>
          <CheckRow
            // The record stores a pause flag, but the row reads the positive
            // choice: on means Automations run, off means an Admin paused them.
            label={t("bot.standing.title")}
            note={t("settings.people.standingWorkPaused.hint")}
            name="automations_running"
            checked={!props.standingWorkPaused}
            status={
              props.loaded
                ? props.standingWorkPaused
                  ? t("settings.general.state.paused")
                  : t("settings.general.state.running")
                : props.status === "error"
                  ? ""
                  : t("common.loading")
            }
            disabled={props.busy}
            onChange={
              props.loaded && props.status === "ready" && props.canManage
                ? (value) => void props.onStandingWorkPaused(!value)
                : undefined
            }
          />
          <Show when={showMultiMemberPolicies()}>
            <CheckRow
              label={t("settings.people.allowPersonalProviders")}
              note={t("settings.people.allowPersonalProviders.hint")}
              name="allow_personal_providers"
              checked={personalAllowed()}
              status={
                props.loaded
                  ? personalAllowed()
                    ? t("settings.general.state.on")
                    : t("settings.general.state.off")
                  : props.status === "error"
                    ? ""
                    : t("common.loading")
              }
              disabled={props.busy}
              onChange={
                props.loaded &&
                props.status === "ready" &&
                props.canManage &&
                props.onAllowPersonalProviders
                  ? (value) => void props.onAllowPersonalProviders?.(value)
                  : undefined
              }
            />
          </Show>
          <Show when={canManageAdmission() && admissionLoaded()}>
            <DetailRow
              label={t("host.admin.admission.title")}
              note={t("host.admin.admission.hint")}
              class="detail-row--inline"
            >
              <SegmentedControl<RegistrationMode>
                label={t("host.admin.admission.mode")}
                value={admissionMode()}
                disabled={admissionBusy()}
                items={[
                  { value: "invite_only", label: t("host.admin.admission.inviteOnly") },
                  { value: "open", label: t("host.admin.admission.open") },
                ]}
                onChange={(value) => void saveAdmission(value)}
              />
              <Show when={admissionError()}>
                {(message) => (
                  <p class="form__error" role="alert">
                    {message()}
                  </p>
                )}
              </Show>
            </DetailRow>
          </Show>
        </div>
      </section>
    </Show>
  );
}
