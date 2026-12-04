import { createSignal, For, Match, Show, Switch } from "solid-js";
import type { Bot, McpServer, PackageView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { botsUsingPackage, ownedBots } from "../model/selectors";
import PluginBotControls from "./PluginBotControls";
import PluginConnection from "./PluginConnection";

export interface PackageDetailViewProps {
  package: PackageView;
  servers: McpServer[];
  bots: Bot[];
  accountId: string;
  isAdmin: boolean;
  members: number;
  busy: boolean;
  error: string | null;
  updateAvailable: boolean;
  scope: "space" | "user";
  onScopeChange: (scope: "space" | "user") => void;
  onBack: () => void;
  backLabel?: string;
  onEnabled?: (enabled: boolean) => Promise<boolean>;
  onRemove?: (plugin: string) => Promise<boolean>;
  onUpdate?: (plugin: string) => Promise<boolean>;
  onConnect: (server: string, token: string) => Promise<void>;
  onSignIn: (server: string, scope: "space" | "user") => Promise<void>;
  onRetry: (server: string) => Promise<void>;
  onBot: (bot: string, enabled: boolean) => Promise<boolean>;
  onInstall?: () => Promise<void>;
  installBusy?: boolean;
}

function homepage(homepage: string | null): string | null {
  if (homepage === null) return null;
  const address = homepage.trim();
  return /^https?:\/\/[^\s]+$/i.test(address) ? address : null;
}

function run(action: () => Promise<unknown>) {
  void action().catch(() => undefined);
}

// Installed packages and previews share one readable page. Connection and Bot
// controls precede the package's contents; machine facts stay collapsed.
export default function PackageDetailView(props: PackageDetailViewProps) {
  const view = (): PackageView => props.package;
  const enabled = (): boolean | null => view().enabled;
  const preview = () => props.onInstall !== undefined || enabled() === null;
  const homepageAddress = () => homepage(view().homepage);
  const hasContents = () => view().servers.length > 0 || view().skills.length > 0;
  const [confirming, setConfirming] = createSignal(false);
  const [removeArmed, setRemoveArmed] = createSignal(false);
  const affectedBots = () => botsUsingPackage(view(), props.bots).length;
  const removeHint = () =>
    affectedBots() === 0
      ? t("plugins.remove.hint.none", { name: view().name })
      : t("plugins.remove.hint", { name: view().name, count: affectedBots() });

  function toggle() {
    const current = enabled();
    const action = props.onEnabled;
    if (props.busy || current === null || action === undefined) return;
    run(() => action(!current));
  }

  function askInstall() {
    if (props.installBusy) return;
    setConfirming(true);
  }

  async function confirmInstall() {
    if (props.installBusy) return;
    setConfirming(false);
    await props.onInstall?.();
  }

  return (
    <div class="library package-detail" data-package-detail={view().plugin ?? "preview"}>
      <div class="library__back">
        <button class="btn btn--quiet" type="button" onClick={props.onBack}>
          <Icon name="chevron-left" size="sm" />
          {props.backLabel ?? t("package.back")}
        </button>
      </div>

      <Show when={props.error}>
        <p class="banner banner--error" role="alert">
          <Icon name="alert" size="sm" />
          {props.error}
        </p>
      </Show>

      <header class="package-detail__intro">
        <Show when={view().icon}>
          {(icon) => <img class="package-detail__icon" src={icon()} alt={t("package.iconAlt")} />}
        </Show>
        <div class="package-detail__title">
          <h1>
            {view().name}{" "}
            <Show when={view().version}>
              {(version) => <span class="muted package-detail__version">{version()}</span>}
            </Show>
          </h1>
          <Show when={view().description}>
            {(description) => <p class="library__description">{description()}</p>}
          </Show>
          <Show when={!preview() && enabled() !== null}>
            <span class={`badge${enabled() ? " browse__installed" : ""}`}>
              {enabled() ? t("package.enabled") : t("package.disabled")}
            </span>
          </Show>
        </div>
        <Show when={preview() ? props.onInstall !== undefined : props.isAdmin}>
          <div class="library__actions">
            <Show when={preview() && !confirming()}>
              <button
                class="btn btn--primary"
                type="button"
                disabled={props.installBusy}
                onClick={askInstall}
              >
                {props.installBusy ? t("package.installing") : t("package.install")}
              </button>
            </Show>
            <Show when={!preview() && props.updateAvailable && props.onUpdate}>
              <button
                class="btn btn--primary"
                type="button"
                disabled={props.busy}
                onClick={() => {
                  const plugin = view().plugin;
                  const action = props.onUpdate;
                  if (plugin !== null && action !== undefined) run(() => action(plugin));
                }}
              >
                {t("plugins.update")}
              </button>
            </Show>
            <Show when={!preview() && props.onEnabled}>
              <button class="btn btn--quiet" type="button" disabled={props.busy} onClick={toggle}>
                {enabled() ? t("integrations.disable") : t("integrations.enable")}
              </button>
            </Show>
          </div>
        </Show>
        <Show when={preview() && !props.isAdmin}>
          <span class="plugin-row__member-note">{t("plugins.memberAdd")}</span>
        </Show>
      </header>

      <Show when={confirming()}>
        <section class="package-detail__confirm" aria-label={t("package.install")}>
          <p>{t("package.install.trust")}</p>
          <div class="library__actions">
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.installBusy}
              onClick={() => setConfirming(false)}
            >
              {t("package.install.cancel")}
            </button>
            <button
              class="btn btn--primary"
              type="button"
              disabled={props.installBusy}
              onClick={() => void confirmInstall()}
            >
              {props.installBusy ? t("package.installing") : t("package.install.confirm")}
            </button>
          </div>
        </section>
      </Show>

      <div class="facts package-detail__facts">
        <Show when={view().author}>
          {(author) => (
            <div class="fact">
              <span class="fact__label">{t("package.author")}</span>
              <span class="fact__value">{author()}</span>
            </div>
          )}
        </Show>
        <Show when={homepageAddress()}>
          {(address) => (
            <div class="fact">
              <span class="fact__label">{t("package.homepage")}</span>
              <span class="fact__value mono">
                <a href={address()} target="_blank" rel="noopener noreferrer">
                  {address()}
                </a>
              </span>
            </div>
          )}
        </Show>
      </div>

      <Show when={view().preview}>
        {(image) => (
          <img class="package-detail__preview" src={image()} alt={t("package.previewAlt")} />
        )}
      </Show>

      <Show when={!preview() && props.servers.length > 0}>
        <section
          class="library__group"
          data-group="connections"
          aria-label={t("plugins.connection.title")}
        >
          <div class="library__head">
            <h2>{t("plugins.connection.title")}</h2>
          </div>
          <PluginConnection
            servers={props.servers}
            accountId={props.accountId}
            isAdmin={props.isAdmin}
            members={props.members}
            busy={props.busy}
            scope={props.scope}
            onScopeChange={props.onScopeChange}
            onSignIn={props.onSignIn}
            onConnect={props.onConnect}
            onRetry={props.onRetry}
          />
        </section>
      </Show>

      <Show when={!preview() && hasContents()}>
        <section class="library__group" data-group="bots" aria-label={t("plugins.bots.title")}>
          <div class="library__head">
            <h2>{t("plugins.bots.title")}</h2>
          </div>
          <PluginBotControls
            contents={view()}
            bots={ownedBots(props.bots, props.accountId)}
            busy={props.busy}
            onSet={props.onBot}
          />
        </section>
      </Show>

      <Show when={!preview() && props.isAdmin && props.onRemove}>
        <div class="package-detail__admin">
          <InlineConfirm
            armed={removeArmed()}
            label={t("common.remove")}
            ariaLabel={t("plugins.remove.named", { name: view().name })}
            confirmLabel={t("plugins.remove.confirm", { name: view().name })}
            hint={removeHint()}
            disabled={props.busy}
            onArm={() => setRemoveArmed(true)}
            onCancel={() => setRemoveArmed(false)}
            onConfirm={async () => {
              const plugin = view().plugin;
              const action = props.onRemove;
              if (plugin === null || action === undefined) return;
              const removed = await action(plugin);
              if (removed) setRemoveArmed(false);
            }}
          />
        </div>
      </Show>

      <section class="library__group" data-group="contents" aria-label={t("package.contents")}>
        <div class="library__head">
          <h2>{t("package.contents")}</h2>
        </div>
        <Show when={hasContents()} fallback={<p class="muted">{t("package.empty")}</p>}>
          <For each={view().servers}>
            {(server) => (
              <div class="library__row" data-package-server={server.server ?? server.name}>
                <div class="library__server">
                  <div class="facts">
                    <div class="fact">
                      <span class="fact__label">{t("package.servers")}</span>
                      <span class="fact__value">{server.name}</span>
                    </div>
                    <Show
                      when={server.transport === "stdio"}
                      fallback={
                        <div class="fact">
                          <span class="fact__label">{t("integrations.address")}</span>
                          <span class="fact__value mono">{server.url}</span>
                        </div>
                      }
                    >
                      <div class="fact">
                        <span class="fact__label">{t("integrations.command")}</span>
                        <span class="fact__value mono">{server.command}</span>
                      </div>
                    </Show>
                  </div>
                </div>
              </div>
            )}
          </For>
          <For each={view().skills}>
            {(skill) => (
              <div class="library__row" data-package-skill={skill.skill ?? skill.name}>
                <div class="library__server">
                  <div class="fact">
                    <span class="fact__label">{t("package.skills")}</span>
                    <span class="fact__value">{skill.name}</span>
                  </div>
                  <Show when={skill.description}>
                    {(description) => <p class="library__description">{description()}</p>}
                  </Show>
                </div>
              </div>
            )}
          </For>
        </Show>
      </section>

      <details class="package-detail__technical" data-technical-details>
        <summary>{t("plugins.technical")}</summary>
        <div class="facts">
          <div class="fact">
            <span class="fact__label">{t("package.source")}</span>
            <span class="fact__value mono">{view().source}</span>
          </div>
          <div class="fact">
            <span class="fact__label">{t("package.digest")}</span>
            <span class="fact__value mono">{view().digest}</span>
          </div>
          <Show when={view().commit}>
            {(commit) => (
              <div class="fact">
                <span class="fact__label">{t("integrations.commit")}</span>
                <span class="fact__value mono">{commit()}</span>
              </div>
            )}
          </Show>
          <Show when={view().engines}>
            {(range) => (
              <div class="fact">
                <span class="fact__label">{t("package.requires")}</span>
                <span class="fact__value">
                  <span class="mono">{range()}</span>{" "}
                  <Switch
                    fallback={
                      <span class="state state--done">
                        <span class="dot" />
                        {t("package.compatible")}
                      </span>
                    }
                  >
                    <Match when={!view().compatible}>
                      <span class="state state--attention">
                        <span class="dot" />
                        {t("package.incompatible")}
                      </span>
                    </Match>
                  </Switch>
                </span>
              </div>
            )}
          </Show>
          <Show when={view().skipped.length > 0}>
            <div class="fact">
              <span class="fact__label">{t("package.skipped")}</span>
              <ul class="package-detail__skipped">
                <For each={view().skipped}>{(line) => <li class="mono">{line}</li>}</For>
              </ul>
            </div>
          </Show>
        </div>
      </details>
    </div>
  );
}
