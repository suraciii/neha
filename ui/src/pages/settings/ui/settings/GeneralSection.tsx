import { createEffect, createSignal, Show } from "solid-js";
import { type Account, type DeploymentConfig, isLocalDeployment } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import CheckRow from "@/shared/ui/CheckRow";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SettingsReadStatus } from "../../model/store";
import type { createMembersSectionState } from "./sectionState";
import "./SettingsGroup.css";
import "./GeneralSection.css";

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
  const readOnly = () => !props.canManage && props.loaded && props.status === "ready";
  const [nameDraft, setNameDraft] = createSignal<string | null>(null);
  const [confirming, setConfirming] = createSignal<
    "automations_running" | "allow_personal_providers" | null
  >(null);
  let sectionElement: HTMLElement | undefined;
  let edit: HTMLButtonElement | undefined;
  let nameInput: HTMLInputElement | undefined;

  createEffect(
    () => props.shown && props.canManage && props.loaded && props.status === "ready",
    (canWrite) => {
      if (!canWrite) setConfirming(null);
    },
  );

  const nameChanged = () => {
    const trimmed = nameDraft()?.trim() ?? "";
    return trimmed !== "" && trimmed !== (currentSpaceName() ?? "").trim();
  };

  function finishRename() {
    setNameDraft(null);
    queueMicrotask(() => edit?.focus());
  }

  const switchFor = (name: string) =>
    sectionElement?.querySelector<HTMLInputElement>(`[name="${name}"]`);

  async function saveSpaceName(event: SubmitEvent) {
    event.preventDefault();
    const name = nameDraft()?.trim();
    if (!name || props.busy || !canRenameSpace() || !nameChanged()) return;
    props.onNote?.(null);
    if (await props.onRenameSpace?.(name)) {
      finishRename();
      props.onNote?.("settings.general.spaceName.saved");
    }
  }

  async function chooseWelcomeBot(value: boolean) {
    setWelcomeWanted(value);
    await props.onWelcomeBot(value);
    setWelcomeWanted(null);
  }

  // Do not let the native thumb report a Space-wide change before confirmation.
  function askBeforeDisabling(name: NonNullable<ReturnType<typeof confirming>>) {
    const input = switchFor(name);
    if (input) input.checked = true;
    setConfirming(name);
  }

  async function confirmDisable() {
    const setting = confirming();
    if (!setting || props.busy || !props.canManage || props.status !== "ready") return;
    const saved =
      setting === "automations_running"
        ? await props.onStandingWorkPaused(true)
        : await props.onAllowPersonalProviders?.(false);
    if (saved) setConfirming(null);
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section settings-general" ref={sectionElement}>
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

        <Show when={currentSpaceName() !== null}>
          <div class="settings-group">
            <Show
              when={canRenameSpace() && nameDraft() !== null}
              fallback={
                <div class="settings-general__name-row">
                  <div class="row__text">
                    <span class="row__meta">{t("settings.general.spaceName")}</span>
                    <span class="row__name">{currentSpaceName()}</span>
                  </div>
                  <Show when={canRenameSpace()}>
                    <button
                      class="btn btn--quiet btn--sm"
                      type="button"
                      ref={edit}
                      disabled={props.busy}
                      onClick={() => {
                        setNameDraft(currentSpaceName());
                        queueMicrotask(() => nameInput?.select());
                      }}
                    >
                      {t("settings.models.edit")}
                    </button>
                  </Show>
                </div>
              }
            >
              <form class="settings-general__name-row" onSubmit={(e) => void saveSpaceName(e)}>
                <input
                  ref={nameInput}
                  class="input"
                  type="text"
                  aria-label={t("settings.general.spaceName")}
                  name="space_name"
                  maxlength={64}
                  value={nameDraft() ?? ""}
                  disabled={props.busy}
                  onInput={(event) => setNameDraft(event.currentTarget.value)}
                />
                <button
                  class="btn btn--ghost"
                  type="button"
                  disabled={props.busy}
                  onClick={finishRename}
                >
                  {t("common.cancel")}
                </button>
                <button
                  class="btn btn--primary"
                  type="submit"
                  disabled={props.busy || !nameChanged()}
                >
                  {props.busy ? t("common.working") : t("common.save")}
                </button>
              </form>
            </Show>
          </div>
        </Show>

        <div class="settings-group">
          <Show when={showMultiMemberPolicies()}>
            <h3 class="settings-group__title">{t("settings.general.members.title")}</h3>
          </Show>
          <div class="rows">
            <Show when={showMultiMemberPolicies()}>
              <CheckRow
                label={t("settings.people.firstBot")}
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
                  ? (value) =>
                      value
                        ? void props.onStandingWorkPaused(false)
                        : askBeforeDisabling("automations_running")
                  : undefined
              }
            >
              <InlineConfirm
                armed={confirming() === "automations_running"}
                label={t("settings.general.pause.confirm")}
                confirmLabel={t("settings.general.pause.confirm")}
                hint={t("settings.general.pause.hint")}
                tone="neutral"
                hiddenTrigger
                disabled={props.busy}
                onArm={() => askBeforeDisabling("automations_running")}
                onCancel={() => setConfirming(null)}
                onConfirm={confirmDisable}
                fallback={() => switchFor("automations_running") ?? null}
              />
            </CheckRow>
            <Show when={showMultiMemberPolicies()}>
              <CheckRow
                label={t("settings.people.allowPersonalProviders")}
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
                    ? (value) =>
                        value
                          ? void props.onAllowPersonalProviders?.(true)
                          : askBeforeDisabling("allow_personal_providers")
                    : undefined
                }
              >
                <InlineConfirm
                  armed={confirming() === "allow_personal_providers"}
                  label={t("settings.general.disablePersonal")}
                  confirmLabel={t("settings.general.disablePersonal")}
                  hint={t("settings.people.allowPersonalProviders.hint")}
                  tone="neutral"
                  hiddenTrigger
                  disabled={props.busy}
                  onArm={() => askBeforeDisabling("allow_personal_providers")}
                  onCancel={() => setConfirming(null)}
                  onConfirm={confirmDisable}
                  fallback={() => switchFor("allow_personal_providers") ?? null}
                />
              </CheckRow>
            </Show>
          </div>
          <Show when={readOnly()}>
            <p class="panel__note">{t("settings.general.readOnly")}</p>
          </Show>
        </div>
      </section>
    </Show>
  );
}
