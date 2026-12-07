import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import CheckRow from "@/shared/ui/CheckRow";
import type { SettingsReadStatus } from "../../model/store";
import type { createMembersSectionState } from "./sectionState";

export default function GeneralSection(props: {
  state: ReturnType<typeof createMembersSectionState>;
  shown: boolean;
  welcomeBot: boolean;
  automationPaused: boolean;
  loaded: boolean;
  status: SettingsReadStatus;
  canManage: boolean;
  busy: boolean;
  onRefresh: () => Promise<void>;
  onWelcomeBot: (value: boolean) => Promise<boolean>;
  onAutomationPaused: (value: boolean) => Promise<boolean>;
}) {
  const { welcomeWanted, setWelcomeWanted } = props.state;
  const welcomeOn = () => welcomeWanted() ?? props.welcomeBot;
  async function chooseWelcomeBot(value: boolean) {
    setWelcomeWanted(value);
    await props.onWelcomeBot(value);
    setWelcomeWanted(null);
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.general")}</h2>
        <p class="settings-section__meta">{t("settings.general.note")}</p>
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

        <div class="rows">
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
          <CheckRow
            label={t("settings.people.automationPaused")}
            note={t("settings.people.automationPaused.hint")}
            name="automation_paused"
            checked={props.automationPaused}
            status={
              props.loaded
                ? props.automationPaused
                  ? t("settings.general.state.paused")
                  : t("settings.general.state.running")
                : props.status === "error"
                  ? ""
                  : t("common.loading")
            }
            disabled={props.busy}
            onChange={
              props.loaded && props.status === "ready" && props.canManage
                ? (value) => void props.onAutomationPaused(value)
                : undefined
            }
          />
        </div>
      </section>
    </Show>
  );
}
