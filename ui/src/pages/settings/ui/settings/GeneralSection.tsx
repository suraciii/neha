import { createEffect, createSignal, Show, untrack } from "solid-js";
import { type Account, type DeploymentConfig, isLocalDeployment } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import CheckRow from "@/shared/ui/CheckRow";
import DetailRow from "@/shared/ui/DetailRow";
import type { SettingsReadStatus } from "../../model/store";
import type { createMembersSectionState } from "./sectionState";

export default function GeneralSection(props: {
  state: ReturnType<typeof createMembersSectionState>;
  shown: boolean;
  account?: Account;
  deployment?: DeploymentConfig | null;
  spaceName?: string | null;
  multiMember?: boolean;
  welcomeBot: boolean;
  standingWorkPaused: boolean;
  allowPersonalProviders?: boolean;
  loaded: boolean;
  status: SettingsReadStatus;
  canManage: boolean;
  busy: boolean;
  onRefresh: () => Promise<void>;
  onRenameSpace?: (name: string) => Promise<boolean>;
  onWelcomeBot: (value: boolean) => Promise<boolean>;
  onStandingWorkPaused: (value: boolean) => Promise<boolean>;
  onAllowPersonalProviders?: (value: boolean) => Promise<boolean>;
  onNote?: (note: MessageKey | null) => void;
}) {
  const { welcomeWanted, setWelcomeWanted } = props.state;
  const welcomeOn = () => welcomeWanted() ?? props.welcomeBot;
  const personalAllowed = () => props.allowPersonalProviders ?? true;
  const localDeployment = () => isLocalDeployment(props.deployment);
  const showMultiMemberPolicies = () => !localDeployment() || props.multiMember === true;
  const currentSpaceName = () => props.spaceName ?? props.deployment?.space_name ?? null;
  const canRenameSpace = () =>
    props.account?.role === "owner" &&
    props.onRenameSpace !== undefined &&
    currentSpaceName() !== null;
  const [nameDraft, setNameDraft] = createSignal(untrack(() => currentSpaceName() ?? ""));

  createEffect(
    () => currentSpaceName(),
    (name) => {
      if (name !== null) setNameDraft(name);
    },
  );

  const nameChanged = () => {
    const trimmed = nameDraft().trim();
    return trimmed !== "" && trimmed !== (currentSpaceName() ?? "").trim();
  };

  async function saveSpaceName(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || !canRenameSpace() || !nameChanged()) return;
    props.onNote?.(null);
    if (await props.onRenameSpace?.(nameDraft().trim())) {
      props.onNote?.("settings.general.spaceName.saved");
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

        <Show when={canRenameSpace()}>
          <form class="panel__form settings-general__name" onSubmit={(e) => void saveSpaceName(e)}>
            <label class="field">
              <span class="field__label">{t("settings.general.spaceName")}</span>
              <div class="settings-general__name-row">
                <input
                  class="input"
                  type="text"
                  name="space_name"
                  maxlength={64}
                  value={nameDraft()}
                  disabled={props.busy}
                  onInput={(event) => setNameDraft(event.currentTarget.value)}
                />
                <button
                  class="btn btn--quiet"
                  type="submit"
                  disabled={props.busy || !nameChanged()}
                >
                  {props.busy ? t("common.working") : t("common.save")}
                </button>
              </div>
            </label>
          </form>
        </Show>

        <Show when={!canRenameSpace() && currentSpaceName()}>
          {(name) => (
            <div class="rows">
              <DetailRow label={t("settings.general.spaceName")} class="detail-row--inline">
                <span>{name()}</span>
              </DetailRow>
            </div>
          )}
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
        </div>
      </section>
    </Show>
  );
}
