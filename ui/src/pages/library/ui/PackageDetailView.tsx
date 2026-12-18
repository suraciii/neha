import { createEffect, createSignal, For, Match, onCleanup, Show, Switch, untrack } from "solid-js";
import type { Bot, McpServer, PackageView, UrlToolView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import StatePill from "@/shared/ui/StatePill";
import type { ServerToolsRead, SkillDetailRead } from "../model/capabilities";
import {
  type DirectoryMeta,
  directoryVerification,
  directoryVerificationKey,
} from "../model/directory";
import type { OAuthAuthMethod, ServerOAuthInfo } from "../model/library";
import { ownedBots } from "../model/selectors";
import { displayPackageDescription, displayPackageName } from "../model/text";
import PluginBotControls from "./PluginBotControls";
import PluginConnection from "./PluginConnection";
import SkillScriptView from "./SkillScriptView";

export interface PackageDetailViewProps {
  package: PackageView;
  servers: McpServer[];
  bots: Bot[];
  accountId: string;
  isAdmin: boolean;
  members: number;
  // A one-person Local Deployment never offers a Space credential scope.
  soloLocal?: boolean;
  busy: boolean;
  error: string | null;
  updateAvailable: boolean;
  scope: "space" | "user";
  onScopeChange: (scope: "space" | "user") => void;
  onEnabled?: (enabled: boolean) => Promise<boolean>;
  onRemove?: (plugin: string) => Promise<boolean>;
  onUpdate?: (plugin: string) => Promise<boolean>;
  onConnect: (server: string, token: string, scope: "space" | "user") => Promise<void>;
  onSignIn: (server: string, scope: "space" | "user") => Promise<void>;
  onRetry: (server: string) => Promise<void>;
  onOAuthInfo: (server: string, refresh?: boolean) => Promise<ServerOAuthInfo | null>;
  onOAuthClientSet: (
    server: string,
    clientId: string,
    clientSecret: string | null,
    scopes: string | null,
    authMethod: OAuthAuthMethod,
    sendResource: boolean,
  ) => Promise<boolean>;
  onOAuthClientClear: (server: string) => Promise<boolean>;
  onBot: (bot: string, enabled: boolean) => Promise<boolean>;
  onInstall?: () => Promise<void>;
  installBusy?: boolean;
  installNote?: string;
  /** Public tools a URL probe read, when this page previews a URL. */
  urlTools?: { tools: UrlToolView[]; total: number };
  /** Whether the previewed URL's server needs a sign-in. */
  signInRequired?: boolean;
  /** The sign-in service's published name, when the probe found one. */
  resourceName?: string | null;
  /** The protected resource's documentation link, when the URL probe read one. */
  resourceDocumentation?: string | null;
  /** A public directory entry's verification, when this previews one. */
  directoryMeta?: DirectoryMeta | null;
  serverTools: Record<string, ServerToolsRead>;
  skillDetails: Record<string, SkillDetailRead>;
  capabilityRevision: number;
  onLoadTools: (server: string, refresh?: boolean) => Promise<void>;
  onLoadSkill: (skill: string, refresh?: boolean) => Promise<void>;
  onLoadScript: (skill: string, script: string) => Promise<string>;
}

function webAddress(address: string | null | undefined): string | null {
  if (address === null || address === undefined) return null;
  const trimmed = address.trim();
  return /^https?:\/\/[^\s]+$/i.test(trimmed) ? trimmed : null;
}

function run(action: () => Promise<unknown>) {
  void action().catch(() => undefined);
}

function ToolDescription(props: { text: string }) {
  const [open, setOpen] = createSignal(false);
  const [clipped, setClipped] = createSignal(false);
  let text: HTMLParagraphElement | undefined;
  let observer: ResizeObserver | undefined;
  const measure = () => {
    if (text === undefined || open()) return;
    setClipped(text.scrollHeight > text.clientHeight + 1);
  };
  const bind = (element: HTMLParagraphElement) => {
    text = element;
    observer?.disconnect();
    queueMicrotask(measure);
    if (typeof ResizeObserver === "undefined") return;
    observer = new ResizeObserver(measure);
    observer.observe(element);
  };
  onCleanup(() => observer?.disconnect());
  const long = () => clipped() || props.text.length > 200 || props.text.includes("\n");
  return (
    <>
      <p ref={bind} class={`muted package-detail__tool-text${open() ? " is-open" : ""}`}>
        {props.text}
      </p>
      <Show when={long()}>
        <Button
          variant="link"
          size="sm"
          class="package-detail__tool-toggle"
          ariaExpanded={open()}
          onClick={() => setOpen((current) => !current)}
        >
          {open() ? t("plugins.tools.less") : t("plugins.tools.more")}
        </Button>
      </Show>
    </>
  );
}

// Installed packages and previews share one readable page. Connection and Bot
// controls precede the package's contents; machine facts stay collapsed.
export default function PackageDetailView(props: PackageDetailViewProps) {
  const view = (): PackageView => props.package;
  const enabled = (): boolean | null => view().enabled;
  const preview = () => props.onInstall !== undefined || enabled() === null;
  const homepageAddress = () => webAddress(view().homepage);
  const documentationAddress = () => webAddress(props.resourceDocumentation);
  const directoryBadge = () => {
    const meta = props.directoryMeta;
    if (meta === null || meta === undefined) return null;
    const verification = directoryVerification(meta);
    return {
      verification,
      icon: verification === "first-party" ? ("shield" as const) : ("globe" as const),
      label: t(directoryVerificationKey(meta)),
    };
  };
  const hasContents = () => view().servers.length > 0 || view().skills.length > 0;
  const bots = () => ownedBots(props.bots, props.accountId);
  const [confirming, setConfirming] = createSignal(false);
  let installButton: HTMLButtonElement | undefined;
  const [removeArmed, setRemoveArmed] = createSignal(false);
  // Tools stay collapsed per server: the first screen names each server and
  // what it brought, and a reader opens the list when they need it.
  const [openTools, setOpenTools] = createSignal<Record<string, boolean>>({});
  const shownName = () => displayPackageName(view().name, view().source);
  const removeHint = () =>
    t(view().servers.length > 0 ? "plugins.remove.hint" : "plugins.remove.hintNoServers", {
      name: shownName(),
    });

  function toggleTools(server: string) {
    setOpenTools((current) => ({ ...current, [server]: current[server] !== true }));
  }

  // Summaries arrive with the package. Tools and Skill bodies are slower reads,
  // so only this open page asks for them, and asks again after a record change.
  createEffect(
    () =>
      [
        props.capabilityRevision,
        view().plugin,
        props.servers
          .map((server) => `${server.server}:${server.connected}:${server.reason ?? ""}`)
          .join("|"),
        view()
          .skills.map((skill) => skill.skill ?? skill.name)
          .join("|"),
      ] as const,
    (_key, previous) => {
      const refresh = previous !== undefined;
      untrack(() => {
        for (const server of props.servers) void props.onLoadTools(server.server, refresh);
        for (const skill of view().skills) {
          if (skill.skill !== null) void props.onLoadSkill(skill.skill, refresh);
        }
      });
    },
  );

  function toggle() {
    const current = enabled();
    const action = props.onEnabled;
    if (props.busy || current === null || action === undefined) return;
    run(() => action(!current));
  }

  function askInstall() {
    if (props.installBusy || props.onInstall === undefined) return;
    setConfirming(true);
  }

  async function confirmInstall() {
    if (props.installBusy || props.onInstall === undefined) return;
    setConfirming(false);
    await props.onInstall?.();
  }

  return (
    <div
      class="library package-detail"
      data-package-detail={view().plugin ?? "preview"}
      aria-busy={props.busy ? "true" : undefined}
    >
      <Show when={props.error}>
        <Banner tone="error" role="alert">
          {props.error}
        </Banner>
      </Show>

      <header class="package-detail__intro">
        <Show when={view().icon}>
          {(icon) => <img class="package-detail__icon" src={icon()} alt={t("package.iconAlt")} />}
        </Show>
        <div class="package-detail__title">
          {/* The page head already names the package; the body states its
              version, description, and marks without repeating the title. */}
          <Show when={view().version}>
            {(version) => <p class="muted package-detail__version">{version()}</p>}
          </Show>
          <Show when={view().description}>
            {(description) => (
              <p class="library__description">
                {displayPackageDescription(view().name, description(), view().source)}
              </p>
            )}
          </Show>
          <div class="package-detail__badges">
            <Show when={directoryBadge()}>
              {(badge) => (
                <span data-directory-badge={badge().verification}>
                  <Badge icon={badge().icon}>{badge().label}</Badge>
                </span>
              )}
            </Show>
            <Show when={!preview() && enabled() !== null}>
              <Badge tone={enabled() ? "success" : "neutral"}>
                {enabled() ? t("package.enabled") : t("package.disabled")}
              </Badge>
            </Show>
            <Show when={!preview() && props.updateAvailable}>
              <Badge tone="warning">{t("plugins.updateAvailable")}</Badge>
            </Show>
          </div>
        </div>
        <Show when={preview() ? props.onInstall !== undefined : props.isAdmin}>
          <div class="library__actions">
            <Show when={preview() && !confirming()}>
              <Button
                ref={(element) => {
                  installButton = element;
                }}
                variant="primary"
                loading={props.installBusy}
                disabled={props.installBusy}
                onClick={askInstall}
              >
                {props.installBusy ? t("package.installing") : t("package.install")}
              </Button>
            </Show>
            <Show when={!preview() && props.onEnabled}>
              <Button variant="quiet" size="sm" disabled={props.busy} onClick={toggle}>
                {enabled() ? t("integrations.disable") : t("integrations.enable")}
              </Button>
            </Show>
            <Show when={!preview() && props.isAdmin && props.updateAvailable && props.onUpdate}>
              <Button
                variant="primary"
                size="sm"
                disabled={props.busy}
                onClick={() => {
                  const plugin = view().plugin;
                  const action = props.onUpdate;
                  if (plugin !== null && action !== undefined) run(() => action(plugin));
                }}
              >
                {t("plugins.update")}
              </Button>
            </Show>
          </div>
        </Show>
        <Show when={preview() && !props.isAdmin}>
          <span class="plugin-row__member-note">{t("plugins.memberAdd")}</span>
        </Show>
        <Show when={preview() && props.installNote}>
          {(note) => <p class="library__description">{note()}</p>}
        </Show>
      </header>

      <Show when={props.onInstall !== undefined}>
        <InlineConfirm
          armed={confirming()}
          hiddenTrigger
          tone="neutral"
          class="package-detail__confirm"
          label={t("package.install")}
          hint={t("package.install.trust")}
          cancelLabel={t("package.install.cancel")}
          confirmLabel={props.installBusy ? t("package.installing") : t("package.install.confirm")}
          working={props.installBusy}
          disabled={props.installBusy}
          fallback={() => installButton}
          onArm={askInstall}
          onCancel={() => setConfirming(false)}
          onConfirm={confirmInstall}
        />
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

      {/* A URL preview states what the live server said: whether its tools need
          a sign-in and the public tools the probe could list. The package facts
          above stay the same shape every preview uses. */}
      <Show
        when={
          props.urlTools !== undefined ||
          props.signInRequired !== undefined ||
          documentationAddress() !== null
        }
      >
        <section
          class="library__group"
          data-group="url-preview"
          aria-label={t("plugins.urlPreview.title")}
        >
          <div class="library-section__head">
            <h2>{t("plugins.urlPreview.title")}</h2>
          </div>
          <div class="facts">
            <Show when={props.signInRequired !== undefined}>
              <div class="fact">
                <span class="fact__label">{t("plugins.urlPreview.signIn")}</span>
                <span class="fact__value">
                  {props.signInRequired
                    ? t("plugins.urlPreview.signInRequired")
                    : t("plugins.urlPreview.noSignIn")}
                </span>
              </div>
            </Show>
            <Show when={props.resourceName}>
              {(name) => (
                <div class="fact">
                  <span class="fact__label">{t("plugins.urlPreview.resource")}</span>
                  <span class="fact__value">{name()}</span>
                </div>
              )}
            </Show>
            <Show when={documentationAddress()}>
              {(address) => (
                <div class="fact" data-url-preview-documentation>
                  <span class="fact__label">{t("plugins.urlPreview.documentation")}</span>
                  <span class="fact__value mono">
                    <a href={address()} target="_blank" rel="noopener noreferrer">
                      {address()}
                    </a>
                  </span>
                </div>
              )}
            </Show>
          </div>
          <Show when={props.urlTools}>
            {(tools) => (
              <div class="library__row" data-url-preview-tools>
                <div class="library__server">
                  <div class="package-detail__server-head">
                    <h3>{t("plugins.urlPreview.tools")}</h3>
                    <Show when={tools().total > 0}>
                      <span class="muted">
                        {t(
                          tools().total === 1
                            ? "plugins.tools.count.one"
                            : "plugins.tools.count.many",
                          { count: tools().total },
                        )}
                      </span>
                    </Show>
                  </div>
                  <Show
                    when={tools().tools.length > 0}
                    fallback={<p class="muted">{t("plugins.urlPreview.noTools")}</p>}
                  >
                    <For each={tools().tools}>
                      {(tool) => (
                        <div class="package-detail__tool">
                          <h4 class="mono">{tool.name}</h4>
                          <Show when={tool.description}>
                            {(description) => (
                              <p class="muted package-detail__tool-text">{description()}</p>
                            )}
                          </Show>
                        </div>
                      )}
                    </For>
                    <Show when={tools().total > tools().tools.length}>
                      <p class="muted">
                        {t("plugins.urlPreview.toolsTruncated", {
                          shown: tools().tools.length,
                          count: tools().total,
                        })}
                      </p>
                    </Show>
                  </Show>
                </div>
              </div>
            )}
          </Show>
        </section>
      </Show>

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
          <div class="library-section__head">
            <h2>{t("plugins.connection.title")}</h2>
          </div>
          <PluginConnection
            servers={props.servers}
            accountId={props.accountId}
            isAdmin={props.isAdmin}
            members={props.members}
            soloLocal={props.soloLocal}
            busy={props.busy}
            scope={props.scope}
            onScopeChange={props.onScopeChange}
            onSignIn={props.onSignIn}
            onConnect={props.onConnect}
            onRetry={props.onRetry}
            onOAuthInfo={props.onOAuthInfo}
            onOAuthClientSet={props.onOAuthClientSet}
            onOAuthClientClear={props.onOAuthClientClear}
          />
        </section>
      </Show>

      <Show when={!preview() && hasContents() && bots().length > 0}>
        <section class="library__group" data-group="bots" aria-label={t("plugins.bots.title")}>
          <div class="library-section__head">
            <h2>{t("plugins.bots.title")}</h2>
          </div>
          <PluginBotControls
            contents={view()}
            bots={bots()}
            busy={props.busy}
            onSet={props.onBot}
          />
        </section>
      </Show>

      <Show when={!preview() && props.servers.length > 0}>
        <section class="library__group" data-group="tools" aria-label={t("plugins.tools.title")}>
          <div class="library-section__head">
            <h2>{t("plugins.tools.title")}</h2>
          </div>
          <For each={props.servers}>
            {(server) => {
              const read = () => props.serverTools[server.server];
              const result = () => read()?.result ?? null;
              function signIn() {
                void props.onSignIn(server.server, props.soloLocal ? "user" : props.scope);
              }
              function retry() {
                void props.onRetry(server.server);
              }
              function reload() {
                void props.onLoadTools(server.server, true);
              }
              const open = () => openTools()[server.server] === true;
              const tools = () => result()?.tools ?? [];
              return (
                <div class="library__row" data-tool-server={server.server}>
                  <div class="library__server">
                    <div class="package-detail__server-head">
                      <h3>{server.name}</h3>
                      <Show when={result() !== null}>
                        <span class="muted">
                          {t(
                            tools().length === 1
                              ? "plugins.tools.count.one"
                              : "plugins.tools.count.many",
                            { count: tools().length },
                          )}
                        </span>
                      </Show>
                      <Show when={tools().length > 0}>
                        <Button
                          variant="quiet"
                          size="sm"
                          class="package-detail__server-toggle"
                          ariaExpanded={open()}
                          onClick={() => toggleTools(server.server)}
                        >
                          {open() ? t("plugins.tools.collapse") : t("plugins.tools.expand")}
                        </Button>
                      </Show>
                    </div>
                    <Switch>
                      <Match when={read() === undefined || read()?.status === "loading"}>
                        <p class="muted" role="status">
                          {t("plugins.tools.loading")}
                        </p>
                      </Match>
                      <Match
                        when={result()?.connected === false && result()?.reason === "auth_required"}
                      >
                        <p class="muted" role="status">
                          {t("plugins.tools.authRequired")}
                        </p>
                        <Button
                          variant="quiet"
                          size="sm"
                          aria-label={t("plugins.tools.signInNamed", { name: server.name })}
                          onClick={signIn}
                        >
                          {t("integrations.signIn")}
                        </Button>
                      </Match>
                      <Match
                        when={result()?.connected === false && result()?.reason === "unreachable"}
                      >
                        <Banner
                          tone="error"
                          role="alert"
                          action={
                            <Button
                              variant="quiet"
                              size="sm"
                              ariaLabel={t("plugins.tools.retryNamed", { name: server.name })}
                              onClick={retry}
                            >
                              {t("common.retry")}
                            </Button>
                          }
                        >
                          {t("plugins.tools.unreachable")}
                        </Banner>
                      </Match>
                      <Match when={result()?.connected === false && result()?.reason === "failed"}>
                        <Banner
                          tone="error"
                          role="alert"
                          action={
                            <Button
                              variant="quiet"
                              size="sm"
                              ariaLabel={t("plugins.tools.retryNamed", { name: server.name })}
                              onClick={retry}
                            >
                              {t("common.retry")}
                            </Button>
                          }
                        >
                          {t("plugins.tools.connectionFailed")}
                        </Banner>
                      </Match>
                      <Match when={read()?.status === "error"}>
                        <Banner
                          tone="error"
                          role="alert"
                          action={
                            <Button
                              variant="quiet"
                              size="sm"
                              ariaLabel={t("plugins.tools.retryNamed", { name: server.name })}
                              onClick={reload}
                            >
                              {t("common.retry")}
                            </Button>
                          }
                        >
                          {read()?.error ?? t("plugins.tools.failed")}
                        </Banner>
                      </Match>
                      <Match when={result()?.connected === false}>
                        <p class="muted">{t("plugins.tools.connect")}</p>
                        <Button
                          variant="quiet"
                          size="sm"
                          ariaLabel={t("plugins.tools.signInNamed", { name: server.name })}
                          onClick={signIn}
                        >
                          {t("integrations.signIn")}
                        </Button>
                      </Match>
                      <Match when={result() !== null && result()?.tools.length === 0}>
                        <p class="muted">{t("plugins.tools.empty")}</p>
                      </Match>
                    </Switch>
                    <Show when={open() && result() !== null && tools().length > 0}>
                      <For each={tools()}>
                        {(tool) => (
                          <div class="package-detail__tool">
                            <h4 class="mono">{tool.name}</h4>
                            <Show when={tool.description}>
                              {(description) => <ToolDescription text={description()} />}
                            </Show>
                          </div>
                        )}
                      </For>
                    </Show>
                    <Show when={result()?.truncated}>
                      <p class="muted">{t("plugins.tools.truncated")}</p>
                    </Show>
                  </div>
                </div>
              );
            }}
          </For>
        </section>
      </Show>

      <Show when={!preview() && view().skills.length > 0}>
        <section class="library__group" data-group="skills" aria-label={t("plugins.skills.title")}>
          <div class="library-section__head">
            <h2>{t("plugins.skills.title")}</h2>
          </div>
          <For each={view().skills}>
            {(skill) => {
              const skillId = skill.skill;
              const read = () => (skillId === null ? undefined : props.skillDetails[skillId]);
              const detail = () => read()?.detail ?? null;
              function retry() {
                if (skillId !== null) void props.onLoadSkill(skillId, true);
              }
              return (
                <div class="library__row" data-package-skill-detail={skill.skill ?? skill.name}>
                  <div class="library__server">
                    <h3>{skill.name}</h3>
                    <Show when={skill.description}>
                      {(description) => <p class="library__description">{description()}</p>}
                    </Show>
                    <Switch>
                      <Match when={read() === undefined || read()?.status === "loading"}>
                        <p class="muted" role="status">
                          {t("plugins.skills.loading")}
                        </p>
                      </Match>
                      <Match when={read()?.status === "error"}>
                        <Banner
                          tone="error"
                          role="alert"
                          action={
                            <Show when={skill.skill !== null}>
                              <Button variant="quiet" size="sm" onClick={retry}>
                                {t("common.retry")}
                              </Button>
                            </Show>
                          }
                        >
                          {read()?.error ?? t("plugins.skills.failed")}
                        </Banner>
                      </Match>
                      <Match when={detail()}>
                        {(held) => (
                          <Disclosure
                            class="package-detail__skill"
                            title={t("plugins.skills.details")}
                          >
                            <p class="package-detail__body">{held().body}</p>
                            <Show when={held().references.length > 0}>
                              <div class="fact">
                                <span class="fact__label">{t("plugins.skills.references")}</span>
                                <ul class="package-detail__files">
                                  <For each={held().references}>
                                    {(file) => <li class="mono">{file.name}</li>}
                                  </For>
                                </ul>
                              </div>
                            </Show>
                            <Show when={held().assets.length > 0}>
                              <div class="fact">
                                <span class="fact__label">{t("plugins.skills.assets")}</span>
                                <ul class="package-detail__files">
                                  <For each={held().assets}>
                                    {(file) => <li class="mono">{file.name}</li>}
                                  </For>
                                </ul>
                              </div>
                            </Show>
                            <Show when={held().scripts.length > 0}>
                              <div class="package-detail__scripts">
                                <span class="field__label">{t("plugins.skills.scripts")}</span>
                                <Show when={held().truncated}>
                                  <p class="muted">{t("plugins.skills.truncated")}</p>
                                </Show>
                                <For each={held().scripts}>
                                  {(script) => (
                                    <SkillScriptView
                                      skill={held().skill}
                                      script={script}
                                      onLoad={props.onLoadScript}
                                    />
                                  )}
                                </For>
                              </div>
                            </Show>
                          </Disclosure>
                        )}
                      </Match>
                    </Switch>
                  </div>
                </div>
              );
            }}
          </For>
        </section>
      </Show>

      {/* An installed package already lists its connection, Bots, tools, and
          skills above; the Contents recap belongs to the preview only. */}
      <Show when={preview()}>
        <section class="library__group" data-group="contents" aria-label={t("package.contents")}>
          <div class="library-section__head">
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
      </Show>

      <Disclosure
        class="package-detail__technical"
        data-technical-details
        title={t("plugins.technical")}
      >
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
                  <StatePill
                    state={view().compatible ? "connected" : "attention"}
                    label={t(view().compatible ? "package.compatible" : "package.incompatible")}
                  />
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
      </Disclosure>

      <Show when={!preview() && props.isAdmin && props.onRemove}>
        <div class="package-detail__admin">
          <InlineConfirm
            armed={removeArmed()}
            label={t("common.remove")}
            ariaLabel={t("plugins.remove.named", { name: shownName() })}
            confirmLabel={t("plugins.remove.confirm", { name: shownName() })}
            hint={removeHint()}
            disabled={props.busy}
            actionVariant="danger"
            actionSize="sm"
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
    </div>
  );
}
