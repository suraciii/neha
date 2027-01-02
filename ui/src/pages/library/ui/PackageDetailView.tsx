import { createEffect, createSignal, For, Match, onCleanup, Show, Switch, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { Bot, McpServer, PluginView, UrlToolView, VaultEntry } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import { createNarrowViewport } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import StatePill from "@/shared/ui/StatePill";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  botAccessSummary,
  packageHasEnableable,
  packageReady,
  packageSetupReady,
} from "../model/botAccess";
import type { ServerToolsRead, SkillDetailRead } from "../model/capabilities";
import {
  type DirectoryMeta,
  directoryVerification,
  directoryVerificationKey,
} from "../model/directory";
import { featuresForPackage } from "../model/features";
import type { OAuthAuthMethod, ServerOAuthInfo } from "../model/library";
import { ownedBots } from "../model/selectors";
import { displayPackageDescription, displayPackageName } from "../model/text";
import PluginConnection, { oauthTokenPreferred } from "./PluginConnection";
import SkillScriptView from "./SkillScriptView";

export interface PackageDetailViewProps {
  package: PluginView;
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
  onUpdate?: (plugin: string) => Promise<boolean>;
  /** Open the same-level Bot assignment page for this package. */
  onBots?: () => void;
  /** The Bot the fresh install enabled automatically, when one did. */
  autoBotName?: string | null;
  onUndoAutomatic?: () => Promise<boolean>;
  onConnect: (server: string, token: string, scope: "space" | "user") => Promise<void>;
  onSignIn: (server: string, scope: "space" | "user") => Promise<void>;
  onRetry: (server: string) => Promise<void>;
  onOAuthInfo: (
    server: string,
    refresh?: boolean,
    silent?: boolean,
  ) => Promise<ServerOAuthInfo | null>;
  onOAuthClientSet: (
    server: string,
    scope: "user" | "space",
    clientId: string,
    clientSecret: string | null,
    scopes: string | null,
    authMethod: OAuthAuthMethod,
    sendResource: boolean,
  ) => Promise<boolean>;
  onOAuthClientClear: (server: string, scope: "user" | "space") => Promise<boolean>;
  onInstall?: () => void;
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
  /** The User's Vault entries; setup reads only their non-secret metadata. */
  vaultEntries?: VaultEntry[];
  /** The Vault listing is still loading or has not been read yet. */
  vaultLoading?: boolean;
  /** Open the Vault settings pane. */
  onOpenVaultSettings?: () => void;
  /** Start the package's setup in a Chat with the Primary Bot. */
  onStartBotPrompt?: (prompt: string) => void;
  /** Open one Bot's Chat with a starter draft to try this connected package. */
  onTryWithBot?: (bot: Bot, prompt: string) => void;
  /** Preferred owned Bot (for example the auto-enabled or originating Bot). */
  preferredBotId?: string | null;
  /** Originating 1:1 Chat Bot when Plugins was opened from an in-chat action. */
  returnToChatBotId?: string | null;
  /** Close Plugins back to the originating Bot's Chat without injecting a prompt. */
  onReturnToChat?: (bot: Bot) => void;
}

function webAddress(address: string | null | undefined): string | null {
  if (address === null || address === undefined) return null;
  const trimmed = address.trim();
  return /^https?:\/\/[^\s]+$/i.test(trimmed) ? trimmed : null;
}

function homepageLabel(address: string): string {
  try {
    const host = new URL(address).hostname.replace(/^www\./, "");
    return host === "github.com" ? "GitHub" : host;
  } catch {
    return address;
  }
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

// Installed packages and previews share one readable page. The same features
// and homepage lead every package; connection and a one-line Bot summary
// follow only for an installed package, and machine facts plus Skill contents
// stay folded under Technical details.
export default function PackageDetailView(props: PackageDetailViewProps) {
  const view = (): PluginView => props.package;
  const narrow = createNarrowViewport();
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
  const features = () => featuresForPackage(view());
  const owned = () => ownedBots(props.bots, props.accountId);
  const access = () => botAccessSummary(owned(), view());
  const ready = () => packageReady(props.servers, view());
  const hasEnableable = () => packageHasEnableable(view());
  const setup = () => {
    if (preview() || view().servers.length > 0) return undefined;
    return view().setup ?? undefined;
  };
  const setupReady = () => {
    const declared = setup();
    return (
      declared !== undefined &&
      packageSetupReady(props.vaultEntries ?? [], owned(), view(), declared, props.accountId)
    );
  };
  const setupAction = () => {
    if (setup() === undefined) return "";
    return view().name === "email" ? t("plugins.setup.connectEmail") : t("plugins.setup.connect");
  };
  const accessLabel = () => {
    const current = access();
    if (current.kind === "none") return t("plugins.bots.noneOwned");
    if (current.kind === "choose") return t("plugins.bots.choose");
    if (current.kind === "all") return t("plugins.bots.all", { count: current.count });
    if (current.kind === "names") {
      return current.enabled
        .map((bot) => botDisplayName(bot, props.bots, []))
        .join(locale() === "zh-CN" ? "、" : ", ");
    }
    return t("plugins.bots.some", { count: current.count });
  };
  const shownName = () => displayPackageName(view().name, view().source);
  const returnBot = (): Bot | undefined => {
    if (props.onReturnToChat === undefined) return undefined;
    const originId = props.returnToChatBotId;
    if (originId == null) return undefined;
    if (enabled() === false) return undefined;
    if (setup() !== undefined && !setupReady()) return undefined;
    return access().enabled.find((bot) => bot.id === originId);
  };
  const tryBot = (): Bot | undefined => {
    if (props.onTryWithBot === undefined) return undefined;
    if (enabled() === false) return undefined;
    if (setup() !== undefined && !setupReady()) return undefined;
    const enabledOwned = access().enabled;
    if (enabledOwned.length === 0) return undefined;
    const preferred = props.preferredBotId;
    return (
      (preferred != null ? enabledOwned.find((bot) => bot.id === preferred) : undefined) ??
      enabledOwned.find((bot) => bot.primary === true) ??
      enabledOwned[0]
    );
  };
  const tryPrompt = () =>
    view().source === "builtin://official" && view().name === "github"
      ? t("plugins.tryWithBot.prompt.github")
      : t("plugins.tryWithBot.prompt", { name: shownName() });
  const subtitle = () => {
    const page = view();
    const parts =
      page.source === "builtin://official" ? [page.author] : [page.author, page.version];
    return parts.filter((part): part is string => part !== null).join(" · ");
  };
  const [openTools, setOpenTools] = createSignal<Record<string, boolean>>({});
  const [probedOAuth, setProbedOAuth] = createSignal<Record<string, ServerOAuthInfo>>({});

  function toggleTools(server: string) {
    setOpenTools((current) => ({ ...current, [server]: current[server] !== true }));
  }

  function rememberProbedOAuth(server: string, info: ServerOAuthInfo | null) {
    setProbedOAuth((existing) => {
      if (info === null) {
        if (!(server in existing)) return existing;
        const next = { ...existing };
        delete next[server];
        return next;
      }
      return { ...existing, [server]: info };
    });
  }

  const toolsTokenPreferred = (server: McpServer) =>
    oauthTokenPreferred(server, probedOAuth()[server.server]);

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
        <Show
          when={view().icon}
          fallback={
            <span class="package-detail__glyph" aria-hidden="true">
              <Icon name="server" />
            </span>
          }
        >
          {(icon) => <img class="package-detail__icon" src={icon()} alt={t("plugin.iconAlt")} />}
        </Show>
        <div class="package-detail__title">
          <h1 class="package-detail__name" data-package-name>
            {shownName()}
          </h1>
          <Show when={subtitle()}>
            {(text) => <p class="package-detail__subtitle">{text()}</p>}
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
                {enabled() ? t("plugin.enabled") : t("plugin.disabled")}
              </Badge>
            </Show>
            <Show when={!preview() && props.updateAvailable}>
              <Badge tone="warning">{t("plugins.updateAvailable")}</Badge>
            </Show>
          </div>
        </div>
        <div class="package-detail__identity-action">
          <Show when={preview() && props.onInstall !== undefined}>
            <Button
              variant="primary"
              loading={props.installBusy}
              disabled={props.installBusy}
              onClick={() => props.onInstall?.()}
            >
              {props.installBusy ? t("plugin.installing") : t("plugin.install")}
            </Button>
          </Show>
          <Show when={preview() && props.onInstall === undefined && !props.isAdmin}>
            <span class="plugin-row__member-note">{t("plugins.memberAdd")}</span>
          </Show>
          <Show when={!preview()}>
            <span class="package-detail__installed" data-package-installed>
              <Icon name="check" size="sm" />
              {t("browse.installed")}
            </span>
            <Show when={props.isAdmin && props.updateAvailable && props.onUpdate}>
              <Button
                variant="soft"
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
          </Show>
        </div>
      </header>

      <Show when={preview() && props.installNote}>
        {(note) => <p class="library__description package-detail__note">{note()}</p>}
      </Show>

      {/* On a phone the connection controls lead the installed page; desktop
          keeps Features first, then Connections. A keyed list moves the same
          nodes between the two orders, so the connection form keeps its state
          across the narrow breakpoint. */}
      <For
        each={
          narrow() ? (["connections", "overview"] as const) : (["overview", "connections"] as const)
        }
      >
        {(section) =>
          section === "connections" ? (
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
                  packageName={view().name}
                  packageSource={view().source}
                  busy={props.busy}
                  scope={props.scope}
                  onScopeChange={props.onScopeChange}
                  onSignIn={props.onSignIn}
                  onConnect={props.onConnect}
                  onRetry={props.onRetry}
                  onOAuthInfo={props.onOAuthInfo}
                  onOAuthClientSet={props.onOAuthClientSet}
                  onOAuthClientClear={props.onOAuthClientClear}
                  onOAuthProbe={rememberProbedOAuth}
                />
              </section>
            </Show>
          ) : (
            <>
              <Show when={features().length > 0}>
                <section
                  class="library__group package-detail__features"
                  data-group="features"
                  aria-label={t("plugins.features.title")}
                >
                  <div class="library-section__head">
                    <h2>{t("plugins.features.title")}</h2>
                  </div>
                  <ul class="package-detail__feature-list">
                    <For each={features()}>
                      {(feature) => (
                        <li class="package-detail__feature">
                          <Icon name={feature.icon} class="package-detail__feature-icon" />
                          <div class="package-detail__feature-text">
                            <h3>{feature.title}</h3>
                            <p>{feature.description}</p>
                          </div>
                        </li>
                      )}
                    </For>
                  </ul>
                </section>
              </Show>

              <Show when={!preview() && !hasEnableable()}>
                <p class="muted package-detail__nothing" data-nothing-to-enable>
                  {t("plugins.add.nothingToEnable")}
                </p>
              </Show>

              {/* A URL preview states what the live server said: whether its tools need
          a sign-in and the public tools the probe could list. */}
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
                  <img class="package-detail__preview" src={image()} alt={t("plugin.previewAlt")} />
                )}
              </Show>

              <Show when={preview()}>
                <section
                  class="package-detail__safety facts"
                  data-preview-safety
                  aria-label={t("plugins.preview.safety")}
                >
                  <div class="fact">
                    <span class="fact__label">{t("plugin.source")}</span>
                    <span class="fact__value mono">{view().source}</span>
                  </div>
                  <div class="fact">
                    <span class="fact__label">{t("plugin.digest")}</span>
                    <span class="fact__value mono">{view().digest}</span>
                  </div>
                </section>
              </Show>
            </>
          )
        }
      </For>

      {/* A pure Skill package that declares setup reuses the connection slot
          for its credential: the state of the Vault entry and the two ways to
          bring it in, a Primary Bot Chat or the Vault itself. */}
      <Show when={setup()}>
        {(declared) => (
          <section
            class="library__group package-detail__setup"
            data-group="connections"
            aria-label={t("plugins.connection.title")}
          >
            <div class="library-section__head">
              <h2>{t("plugins.connection.title")}</h2>
            </div>
            <Show
              when={!props.vaultLoading}
              fallback={
                <p class="muted package-detail__setup-checking" role="status" data-setup-checking>
                  {t("plugins.setup.checking")}
                </p>
              }
            >
              <div class="package-detail__setup-body">
                <Show
                  when={setupReady()}
                  fallback={
                    <span data-setup-state="pending">
                      <StatePill state="attention" label={t("plugins.setup.pending")} />
                    </span>
                  }
                >
                  <span data-setup-state="ready">
                    <StatePill state="connected" label={t("plugins.setup.ready")} />
                  </span>
                </Show>
                <div class="package-detail__setup-actions">
                  <Show when={!setupReady()}>
                    <Button
                      variant="primary"
                      onClick={() => props.onStartBotPrompt?.(declared().prompt)}
                    >
                      {setupAction()}
                    </Button>
                  </Show>
                  <Button
                    variant={setupReady() ? "quiet" : "soft"}
                    size={setupReady() ? "sm" : undefined}
                    onClick={() => props.onOpenVaultSettings?.()}
                  >
                    {t("plugins.setup.openVault")}
                  </Button>
                </div>
              </div>
            </Show>
          </section>
        )}
      </Show>

      <Show when={!preview() && ready() && hasEnableable()}>
        <section
          class="library__group package-detail__access-wrap"
          data-group="bots"
          aria-label={t("plugins.bots.access")}
        >
          <button
            type="button"
            class="package-detail__access"
            data-bots-summary
            disabled={props.onBots === undefined}
            onClick={() => props.onBots?.()}
          >
            <span class="package-detail__access-title">{t("plugins.bots.access")}</span>
            <span class="package-detail__access-target">
              <Show when={access().avatars.length > 0}>
                <span class="package-detail__bot-stack" aria-hidden="true">
                  <For each={access().avatars}>
                    {(bot) => <BotAvatar name={bot.name} picture={bot.picture} size="sm" />}
                  </For>
                </span>
              </Show>
              <span class="package-detail__access-label">{accessLabel()}</span>
              <Icon name="chevron-right" size="sm" />
            </span>
          </button>
          <Show when={props.autoBotName}>
            {(bot) => (
              <div class="package-detail__auto" role="status">
                <span>{t("plugins.add.enabledFor", { bot: bot() })}</span>
                <Button
                  variant="link"
                  size="sm"
                  disabled={props.busy}
                  onClick={() => void props.onUndoAutomatic?.()}
                >
                  {t("plugins.add.undo")}
                </Button>
              </div>
            )}
          </Show>
          <Show
            when={returnBot()}
            fallback={
              <Show when={tryBot()}>
                {(bot) => (
                  <div class="package-detail__try">
                    <Button
                      variant="quiet"
                      size="sm"
                      data-try-with-bot=""
                      disabled={props.busy}
                      onClick={() => props.onTryWithBot?.(bot(), tryPrompt())}
                    >
                      {t("plugins.tryWithBot.action", {
                        bot: botDisplayName(bot(), props.bots, []),
                      })}
                    </Button>
                  </div>
                )}
              </Show>
            }
          >
            {(bot) => (
              <div class="package-detail__try">
                <Button
                  variant="primary"
                  size="sm"
                  data-return-to-chat=""
                  onClick={() => props.onReturnToChat?.(bot())}
                >
                  {t("plugins.returnToChat.action", {
                    bot: botDisplayName(bot(), props.bots, []),
                  })}
                </Button>
              </div>
            )}
          </Show>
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
                            result()?.truncated === true
                              ? "plugins.tools.count.truncated"
                              : tools().length === 1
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
                          {toolsTokenPreferred(server)
                            ? t("plugins.tools.tokenPreferred")
                            : t("plugins.tools.authRequired")}
                        </p>
                        <Show when={!toolsTokenPreferred(server)}>
                          <Button
                            variant="quiet"
                            size="sm"
                            ariaLabel={t("plugins.tools.signInNamed", { name: server.name })}
                            onClick={signIn}
                          >
                            {t("integrations.signIn")}
                          </Button>
                        </Show>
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
                        <p class="muted">
                          {toolsTokenPreferred(server)
                            ? t("plugins.tools.tokenPreferred")
                            : t("plugins.tools.connect")}
                        </p>
                        <Show when={!toolsTokenPreferred(server)}>
                          <Button
                            variant="quiet"
                            size="sm"
                            ariaLabel={t("plugins.tools.signInNamed", { name: server.name })}
                            onClick={signIn}
                          >
                            {t("integrations.signIn")}
                          </Button>
                        </Show>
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

      <Show when={homepageAddress()}>
        {(address) => {
          const [linkEl, setLinkEl] = createSignal<HTMLAnchorElement>();
          const linkTip = useTooltip({
            content: address,
            anchor: linkEl,
            describe: () => true,
            keyboardFocusOnly: true,
          });
          return (
            <>
              <a
                ref={setLinkEl}
                class="package-detail__homepage"
                href={address()}
                target="_blank"
                rel="noopener noreferrer"
                onMouseEnter={linkTip.onMouseEnter}
                onMouseLeave={linkTip.onMouseLeave}
                onPointerDown={linkTip.onPointerDown}
                onFocus={linkTip.onFocusIn}
                onBlur={linkTip.onFocusOut}
              >
                <span>{t("plugin.homepage")}</span>
                <span class="package-detail__homepage-link">
                  {homepageLabel(address())}
                  <Icon name="external" size="sm" />
                </span>
              </a>
              <TooltipPopover
                anchor={linkEl()}
                open={linkTip.open()}
                tooltipId={linkTip.tooltipId}
                content={address()}
                onClose={linkTip.hide}
              />
            </>
          );
        }}
      </Show>

      <Disclosure
        class="package-detail__technical"
        data-technical-details
        title={t("plugins.technical")}
      >
        <div class="facts">
          <div class="fact">
            <span class="fact__label">{t("plugin.source")}</span>
            <span class="fact__value mono">{view().source}</span>
          </div>
          <Show when={view().version}>
            {(version) => (
              <div class="fact">
                <span class="fact__label">{t("plugin.version")}</span>
                <span class="fact__value mono">{version()}</span>
              </div>
            )}
          </Show>
          <div class="fact">
            <span class="fact__label">{t("plugin.identifier")}</span>
            <span class="fact__value mono">{view().name}</span>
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
                <span class="fact__label">{t("plugin.requires")}</span>
                <span class="fact__value">
                  <span class="mono">{range()}</span>{" "}
                  <StatePill
                    state={view().compatible ? "connected" : "attention"}
                    label={t(view().compatible ? "plugin.compatible" : "plugin.incompatible")}
                  />
                </span>
              </div>
            )}
          </Show>
          <Show when={view().servers.length > 0}>
            <div class="fact">
              <span class="fact__label">{t("plugin.servers")}</span>
              <ul class="package-detail__files">
                <For each={view().servers}>
                  {(server) => (
                    <li>
                      <span class="package-detail__fact-name">{server.name}</span>{" "}
                      <span class="mono muted">
                        {server.transport === "stdio" ? server.command : server.url}
                      </span>
                    </li>
                  )}
                </For>
              </ul>
            </div>
          </Show>
          <Show when={view().skills.length > 0}>
            <div class="fact">
              <span class="fact__label">{t("plugin.skills")}</span>
              <ul class="package-detail__files">
                <For each={view().skills}>
                  {(skill) => (
                    <li>
                      <span class="package-detail__fact-name">{skill.name}</span>
                      <Show when={skill.description}>
                        {(description) => <span class="muted"> {description()}</span>}
                      </Show>
                    </li>
                  )}
                </For>
              </ul>
            </div>
          </Show>
          <Show when={view().skipped.length > 0}>
            <div class="fact">
              <span class="fact__label">{t("plugin.skipped")}</span>
              <ul class="package-detail__skipped">
                <For each={view().skipped}>{(line) => <li class="mono">{line}</li>}</For>
              </ul>
            </div>
          </Show>
          <div class="fact">
            <span class="fact__label">{t("plugin.digest")}</span>
            <span class="fact__value mono">{view().digest}</span>
          </div>
        </div>

        <Show when={!preview() && view().skills.length > 0}>
          <section
            class="library__group"
            data-group="skills"
            aria-label={t("plugins.skills.title")}
          >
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
      </Disclosure>
    </div>
  );
}
