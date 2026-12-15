import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import StatePill from "@/shared/ui/StatePill";
import type { createInstallFlow } from "../model/installFlow";
import type { ServerOAuthInfo } from "../model/library";
import PluginBotControls from "./PluginBotControls";
import PluginConnection from "./PluginConnection";

export interface AddFlowViewProps {
  flow: ReturnType<typeof createInstallFlow>;
  accountId: string;
  isAdmin: boolean;
  members: number;
  busy: boolean;
  onOAuthInfo: (server: string, refresh?: boolean) => Promise<ServerOAuthInfo | null>;
  onOAuthClientSet: (
    server: string,
    clientId: string,
    clientSecret: string | null,
    scopes: string | null,
  ) => Promise<boolean>;
  onOAuthClientClear: (server: string) => Promise<boolean>;
  onViewDetails: (plugin: string) => void;
}

// The add flow stays inside the Plugins page. Installation is one working
// state; connection appears only for a server that is not connected; Bot
// enrollment follows the same package identifiers the detail page uses.
export default function AddFlowView(props: AddFlowViewProps) {
  const done = () => {
    props.flow.actions.finish();
  };
  const viewDetails = () => {
    const plugin = props.flow.packageView()?.plugin;
    done();
    if (plugin !== null && plugin !== undefined) props.onViewDetails(plugin);
  };

  return (
    <section class="library__group plugin-flow" data-add-flow={props.flow.step()}>
      <Show when={props.flow.error()}>
        <p class="banner banner--error" role="alert">
          <Icon name="alert" size="sm" />
          {props.flow.error()}
        </p>
      </Show>

      <Show when={props.flow.step() === "installing"}>
        <div class="library-section__head">
          <h2>{t("plugins.add.installingTitle", { name: props.flow.displayName() })}</h2>
        </div>
        <p class="muted library__loading" role="status">
          {t("plugins.add.installing")}
        </p>
      </Show>

      <Show when={props.flow.step() === "failed"}>
        <div class="library-section__head">
          <h2>{t("plugins.add.failedTitle", { name: props.flow.displayName() })}</h2>
        </div>
        <p class="library__description">{t("plugins.add.failedHint")}</p>
        <div class="library__actions plugin-flow__actions">
          <button class="btn btn--quiet btn--sm" type="button" onClick={done}>
            {t("plugins.add.back")}
          </button>
        </div>
      </Show>

      <Show when={props.flow.step() === "connect"}>
        <div class="library-section__head">
          <h2>{t("plugins.add.connectTitle", { name: props.flow.displayName() })}</h2>
        </div>
        <p class="library__description plugin-flow__lede">{t("plugins.add.connectHint")}</p>
        <PluginConnection
          servers={props.flow.servers()}
          accountId={props.accountId}
          isAdmin={props.isAdmin}
          members={props.members}
          busy={props.busy}
          scope={props.flow.connectionScope()}
          onScopeChange={props.flow.actions.setScope}
          onSignIn={async (server) => props.flow.actions.signIn(server)}
          onConnect={props.flow.actions.connect}
          onRetry={props.flow.actions.retry}
          onOAuthInfo={props.onOAuthInfo}
          onOAuthClientSet={props.onOAuthClientSet}
          onOAuthClientClear={props.onOAuthClientClear}
        />
      </Show>

      <Show when={props.flow.step() === "enable"}>
        <div class="library-section__head">
          <h2>{t("plugins.add.enableTitle", { name: props.flow.displayName() })}</h2>
        </div>
        <Show
          when={props.flow.hasEnableable()}
          fallback={<p class="muted">{t("plugins.add.nothingToEnable")}</p>}
        >
          <Show
            when={props.flow.automaticBotName()}
            fallback={
              <Show
                when={props.flow.bots().length > 0}
                fallback={<p class="muted">{t("plugins.add.noBots")}</p>}
              >
                <PluginBotControls
                  contents={props.flow.packageView() ?? { servers: [], skills: [] }}
                  bots={props.flow.bots()}
                  busy={props.busy}
                  onSet={props.flow.actions.setBot}
                />
                <Show when={props.flow.bots().length > 1}>
                  <div class="library__actions plugin-flow__actions">
                    <button
                      class="btn btn--quiet btn--sm"
                      type="button"
                      disabled={props.busy}
                      onClick={() => void props.flow.actions.enableAll()}
                    >
                      <Icon name="check" size="sm" />
                      {t("plugins.bots.enableAll")}
                    </button>
                  </div>
                </Show>
              </Show>
            }
          >
            {(bot) => (
              <div class="plugin-flow__enabled" role="status">
                <StatePill state="connected" label={t("plugins.add.enabledFor", { bot: bot() })} />
                <button
                  class="btn btn--quiet btn--sm"
                  type="button"
                  disabled={props.busy}
                  onClick={() => void props.flow.actions.undoAutomatic()}
                >
                  {t("plugins.add.undo")}
                </button>
              </div>
            )}
          </Show>
        </Show>
      </Show>

      <Show when={props.flow.step() === "enable" || props.flow.step() === "connect"}>
        <div class="library__actions plugin-flow__actions">
          <button class="btn btn--quiet btn--sm" type="button" disabled={props.busy} onClick={done}>
            {t("plugins.add.done")}
          </button>
          <Show when={props.flow.packageView()?.plugin}>
            {(_plugin) => (
              <button
                class="btn btn--quiet btn--sm"
                type="button"
                disabled={props.busy}
                onClick={() => viewDetails()}
              >
                {t("plugins.add.viewDetails")}
              </button>
            )}
          </Show>
        </div>
      </Show>
    </section>
  );
}
