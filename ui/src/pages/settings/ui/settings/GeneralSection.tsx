import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { createMembersSectionState } from "./sectionState";

export default function GeneralSection(props: {
  state: ReturnType<typeof createMembersSectionState>;
  shown: boolean;
  welcomeBot: boolean;
  standingWorkPaused: boolean;
  loaded: boolean;
  loading: boolean;
  failed: boolean;
  canManage: boolean;
  busy: boolean;
  onWelcomeBot: (value: boolean) => Promise<boolean>;
  onStandingWorkPaused: (value: boolean) => Promise<boolean>;
}) {
  const { welcomeWanted, setWelcomeWanted } = props.state;
  const welcomeOn = () => welcomeWanted() ?? props.welcomeBot;
  const pending = () =>
    props.failed && !props.loading ? t("settings.general.unavailable") : t("common.loading");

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

        <div class="field">
          <label class="check">
            <span>{t("settings.people.firstBot")}</span>
            <Show
              when={props.loaded}
              fallback={<span class="chip chip--default">{pending()}</span>}
            >
              <Show
                when={props.canManage}
                fallback={
                  <span class="chip chip--default">
                    {welcomeOn() ? t("settings.general.state.on") : t("settings.general.state.off")}
                  </span>
                }
              >
                <input
                  type="checkbox"
                  name="welcome_bot"
                  checked={welcomeOn()}
                  disabled={props.busy}
                  onChange={(event) => void chooseWelcomeBot(event.currentTarget.checked)}
                />
              </Show>
            </Show>
          </label>
          <p class="panel__note">{t("settings.people.firstBot.hint")}</p>
        </div>

        <div class="field">
          <label class="check">
            <span>{t("settings.people.standingWorkPaused")}</span>
            <Show
              when={props.loaded}
              fallback={<span class="chip chip--default">{pending()}</span>}
            >
              <Show
                when={props.canManage}
                fallback={
                  <span class="chip chip--default">
                    {props.standingWorkPaused
                      ? t("settings.general.state.paused")
                      : t("settings.general.state.running")}
                  </span>
                }
              >
                <input
                  type="checkbox"
                  name="standing_work_paused"
                  checked={props.standingWorkPaused}
                  disabled={props.busy}
                  onChange={(event) => void props.onStandingWorkPaused(event.currentTarget.checked)}
                />
              </Show>
            </Show>
          </label>
          <p class="panel__note">{t("settings.people.standingWorkPaused.hint")}</p>
        </div>
      </section>
    </Show>
  );
}
