import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type {
  Bot,
  InstalledPlugin,
  McpServer,
  PluginBrowseView,
  Skill,
  SkillUpdateInput,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import Icon, { type IconName } from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill from "@/shared/ui/StatePill";
import { browseEntryFor, matchesAdded, matchesAddedPackage } from "../model/addedFilter";
import type { BrowseFilter } from "../model/browseFilter";
import type { SkillDetailRead, SkillUpdateRead } from "../model/capabilities";
import type { OAuthAuthMethod, ServerOAuthInfo } from "../model/library";
import {
  botsUsingPackage,
  ownedBots,
  packageConnection,
  packageServerIds,
  serverConnection,
} from "../model/selectors";
import { displayPackageDescription, displayPackageName } from "../model/text";
import ConnectionMark from "./ConnectionMark";
import PluginBotControls from "./PluginBotControls";
import PluginConnection from "./PluginConnection";
import SkillEditor from "./SkillEditor";
import "./AddedView.css";

export interface AddedViewProps {
  accountId: string;
  isAdmin: boolean;
  bots: Bot[];
  packages: InstalledPlugin[];
  servers: McpServer[];
  skills: Skill[];
  browse: PluginBrowseView | null;
  busy: boolean;
  error: string | null;
  onPackageOpen: (plugin: string) => Promise<void>;
  onServerConnect: (server: string, token: string) => Promise<void>;
  onServerSignIn: (server: string) => Promise<void>;
  onServerDisconnect: (server: string, clearLegacySpace: boolean) => Promise<void>;
  onServerRetry: (server: string) => Promise<void>;
  onServerRemove: (server: string) => Promise<boolean>;
  onServerOAuthInfo: (
    server: string,
    refresh?: boolean,
    silent?: boolean,
  ) => Promise<ServerOAuthInfo | null>;
  onServerOAuthClientSet: (
    server: string,
    scope: "user" | "space",
    clientId: string,
    clientSecret: string | null,
    scopes: string | null,
    authMethod: OAuthAuthMethod,
    sendResource: boolean,
  ) => Promise<boolean>;
  onServerOAuthClientClear: (server: string, scope: "user" | "space") => Promise<boolean>;
  /** The server whose browser sign-in is still being polled, when any. */
  signingInServer?: string | null;
  /** The authorization page a waiting sign-in can reopen. */
  signingInUrl?: string | null;
  /** A sign-in URL the browser blocked from opening in a popup. */
  signInFallback?: string | null;
  /** Stop polling the current browser sign-in for one server. */
  onCancelServerSignIn?: (server: string) => void;
  onBotServer: (bot: string, server: string, enabled: boolean) => Promise<boolean>;
  onSkillRemove: (skill: string) => Promise<boolean>;
  onBotSkill: (bot: string, skill: string, enabled: boolean) => Promise<boolean>;
  skillDetails: Record<string, SkillDetailRead>;
  skillUpdates: Record<string, SkillUpdateRead>;
  capabilityRevision: number;
  onLoadSkill: (skill: string, refresh?: boolean) => Promise<void>;
  onLoadScript: (skill: string, script: string) => Promise<string>;
  onUpdateSkill: (input: SkillUpdateInput) => Promise<boolean>;
  // The shared list toolbar owns the search and the Bot filter; this view
  // only applies them, so the two tabs narrow through the same controls.
  query: string;
  botFilter: string;
  /** Newly added direct MCP server to expand in place, then clear. */
  focusServer?: string | null;
  onFocusServerHandled?: () => void;
  /** Open one Bot's Chat with a starter draft to try a connected MCP server. */
  onTryWithBot?: (bot: Bot, prompt: string) => void;
  /** Preferred owned Bot (for example the originating Bot from Bot settings). */
  preferredBotId?: string | null;
  onClearFilters: () => void;
  onDiscover: () => void;
}

interface CustomSkillRow {
  id: string;
  skill: Accessor<Skill>;
  setSkill: (skill: Skill) => Skill;
}

function run(action: () => Promise<void>) {
  void action().catch(() => undefined);
}

function botCount(count: number): string {
  return count === 1
    ? t("plugins.bots.count.one", { count })
    : t("plugins.bots.count.many", { count });
}

// One compact row line: the mark, the name and description, the genuine
// connection state, the Bots that use it, and a chevron. The whole line is the
// action: a stretched .plugin-row__action button keeps the existing focus-return
// hook while the chevron stays a decorative mark.
function rowContent(props: {
  icon: () => string | null;
  glyph: IconName;
  name: () => string;
  description: () => string | null;
  status: () => JSX.Element;
  update: () => boolean;
  bots: () => Bot[];
  connect?: () => boolean;
  onConnect?: () => void;
  disabled?: () => boolean;
}) {
  return (
    <>
      <Show
        when={props.icon()}
        fallback={
          <span class="plugin-row__glyph added__glyph" aria-hidden="true">
            <Icon name={props.glyph} />
          </span>
        }
      >
        {(icon) => <img class="plugin-row__icon added__icon" src={icon()} alt="" />}
      </Show>
      <div class="added__copy">
        <div class="added__title">
          <h3 class="added__name">{props.name()}</h3>
          <Show when={props.update()}>
            <Badge tone="warning" class="added__update">
              {t("plugins.updateAvailable")}
            </Badge>
          </Show>
        </div>
        <Show when={props.description()}>
          {(description) => <p class="added__description">{description()}</p>}
        </Show>
      </div>
      <span class="added__status">{props.status()}</span>
      <span class="added__use">
        <Show when={props.bots().length > 0}>
          <span class="added__stack" aria-hidden="true">
            <For each={props.bots().slice(0, 4)}>
              {(bot) => <BotAvatar name={bot.name} picture={bot.picture} />}
            </For>
          </span>
          <span class="added__bots">{botCount(props.bots().length)}</span>
        </Show>
        <Show when={props.bots().length === 0 && props.connect?.() !== true}>
          <span class="added__bots added__bots--none">{t("plugins.added.unused")}</span>
        </Show>
      </span>
      <Show
        when={props.connect?.() === true}
        fallback={
          <span class="added__chevron" aria-hidden="true">
            <Icon name="chevron-right" size="sm" />
          </span>
        }
      >
        <Button
          variant="soft"
          size="sm"
          class="added__signin"
          ariaLabel={t("plugins.added.connectNamed", { name: props.name() })}
          disabled={props.disabled?.() === true}
          onClick={() => props.onConnect?.()}
        >
          {t("plugins.added.connect")}
        </Button>
      </Show>
    </>
  );
}

// Added is the installed list: packages, plus the custom MCP servers and Skills
// that exist. The shared toolbar above it owns search and the Bot filter; the
// view applies them and keeps every custom edit, connection, and removal
// control in place.
export default function AddedView(props: AddedViewProps) {
  const [managing, setManaging] = createSignal<{ kind: "server" | "skill"; id: string } | null>(
    null,
  );
  const [removeArmed, setRemoveArmed] = createSignal(false);
  const [editing, setEditing] = createSignal<string | null>(null);
  let editTrigger: HTMLElement | null = null;
  const query = () => props.query;
  const botFilter = () => props.botFilter;
  // Solid's For keys by object identity. A stable wrapper per Skill id keeps the
  // row and its editor mounted while the accessor publishes each fresh summary.
  const customSkillRows = new Map<string, CustomSkillRow>();
  const bots = () => ownedBots(props.bots, props.accountId);
  const directServers = () => props.servers.filter((server) => server.plugin == null);
  const customSkills = () => props.skills.filter((skill) => skill.plugin == null);
  const totalAdded = () => props.packages.length + directServers().length + customSkills().length;
  const loading = () =>
    props.busy &&
    props.packages.length === 0 &&
    props.servers.length === 0 &&
    props.skills.length === 0;

  function rowsFor(skills: Skill[]): CustomSkillRow[] {
    return skills.map((skill) => {
      const held = customSkillRows.get(skill.id);
      if (held !== undefined) return held;
      const [read, write] = createSignal(skill);
      const row: CustomSkillRow = { id: skill.id, skill: read, setSkill: write };
      customSkillRows.set(skill.id, row);
      return row;
    });
  }

  createEffect(
    () => customSkills(),
    (listed) => {
      const active = new Set(listed.map((skill) => skill.id));
      for (const id of customSkillRows.keys()) {
        if (!active.has(id)) customSkillRows.delete(id);
      }
      for (const skill of listed) customSkillRows.get(skill.id)?.setSkill(skill);
    },
  );

  createEffect(
    () => [props.capabilityRevision, editing(), props.onLoadSkill] as const,
    ([, skill, loadSkill], previous) => {
      if (skill !== null) void loadSkill(skill, previous !== undefined);
    },
  );

  createEffect(
    () => [props.focusServer ?? null, directServers()] as const,
    ([target, listed]) => {
      if (target === null) return;
      if (!listed.some((server) => server.server === target)) return;
      setManaging({ kind: "server", id: target });
      props.onFocusServerHandled?.();
    },
  );

  // A package's server leaves with its package; a row for one never offers a
  // standalone removal the backend refuses.
  const removableServer = (server: McpServer) =>
    server.plugin == null &&
    (server.by === props.accountId || (props.isAdmin && server.scope === "space"));
  const removableSkill = (skill: Skill) =>
    skill.plugin == null &&
    (skill.library === "space" ? props.isAdmin : bots().some((bot) => bot.id === skill.bot));

  const searchFilter = (): BrowseFilter => ({ query: query(), source: "all", category: "all" });
  const matchesPackageSearch = (pkg: InstalledPlugin) =>
    matchesAddedPackage(pkg, props.browse, searchFilter());
  const matchesItemSearch = (fields: (string | null | undefined)[]) =>
    matchesAdded(null, fields, props.browse, searchFilter());

  function usedBy(users: Bot[]): boolean {
    const choice = botFilter();
    if (choice === "all") return true;
    if (choice === "none") return users.length === 0;
    return users.some((bot) => bot.id === choice);
  }

  const packageBots = (pkg: InstalledPlugin) => botsUsingPackage(pkg, props.bots);
  const serverBots = (server: McpServer) =>
    botsUsingPackage({ servers: [{ server: server.server }], skills: [] }, props.bots);
  const skillUsers = (skill: Skill) =>
    botsUsingPackage({ servers: [], skills: [{ skill: skill.id }] }, props.bots);

  const shownPackages = createMemo(() =>
    props.packages.filter((pkg) => matchesPackageSearch(pkg) && usedBy(packageBots(pkg))),
  );
  const shownServers = createMemo(() =>
    directServers().filter(
      (server) =>
        (matchesItemSearch([server.name]) && usedBy(serverBots(server))) ||
        (managing()?.kind === "server" && managing()?.id === server.server),
    ),
  );
  const shownSkillRows = createMemo(() =>
    rowsFor(
      customSkills().filter(
        (skill) =>
          (matchesItemSearch([skill.name, skill.description]) && usedBy(skillUsers(skill))) ||
          editing() === skill.id ||
          (managing()?.kind === "skill" && managing()?.id === skill.id),
      ),
    ),
  );
  const filtered = () => query().trim() !== "" || botFilter() !== "all";
  const anyShown = () =>
    shownPackages().length > 0 || shownServers().length > 0 || shownSkillRows().length > 0;

  function clearFilters() {
    props.onClearFilters();
  }

  function toggle(kind: "server" | "skill", id: string) {
    if (props.busy) return;
    setRemoveArmed(false);
    setEditing(null);
    setManaging((current) => (current?.kind === kind && current.id === id ? null : { kind, id }));
  }

  function editSkill(skill: Skill, trigger: HTMLElement) {
    if (!removableSkill(skill)) return;
    editTrigger = trigger;
    setEditing(skill.id);
  }

  function closeEditor() {
    const trigger = editTrigger;
    editTrigger = null;
    setEditing(null);
    queueMicrotask(() => trigger?.focus());
  }

  function packageServers(pkg: InstalledPlugin): McpServer[] {
    const ids = new Set(packageServerIds(pkg));
    return props.servers.filter((server) => ids.has(server.server));
  }

  function packageRow(pkg: InstalledPlugin) {
    const entry = () => browseEntryFor(pkg, props.browse);
    const connection = () => packageConnection(packageServers(pkg));
    const status = () => {
      if (!pkg.enabled) return <StatePill state="idle" label={t("plugin.disabled")} />;
      if (connection() === "none") {
        return <StatePill state="idle" label={t("plugins.tab.added")} />;
      }
      return <ConnectionMark state={connection} />;
    };
    const connect = () => pkg.enabled && connection() !== "connected" && connection() !== "none";
    return (
      <div class="added__row" data-package={pkg.plugin}>
        {rowContent({
          // Every installed package shows the icon its stored bytes carry.
          // The built-in directory's own entry is a fallback for an installed
          // built-in package whose answer carries no icon.
          icon: () =>
            pkg.icon ?? (pkg.source === "builtin://official" ? (entry()?.icon ?? null) : null),
          glyph: "server",
          name: () => displayPackageName(pkg.name, pkg.source),
          description: () => {
            const known = entry();
            return known === null
              ? null
              : displayPackageDescription(pkg.name, known.description, pkg.source);
          },
          status,
          update: () => entry()?.update_available ?? false,
          bots: () => packageBots(pkg),
          connect,
          onConnect: () => run(() => props.onPackageOpen(pkg.plugin)),
          disabled: () => props.busy,
        })}
        <Button
          variant="ghost"
          class="plugin-row__action"
          ariaLabel={t("plugins.added.openNamed", {
            name: displayPackageName(pkg.name, pkg.source),
          })}
          disabled={props.busy}
          onClick={() => run(() => props.onPackageOpen(pkg.plugin))}
        />
      </div>
    );
  }

  function serverRow(server: McpServer) {
    const open = () => managing()?.kind === "server" && managing()?.id === server.server;
    const tryBot = (): Bot | undefined => {
      if (!server.connected || props.onTryWithBot === undefined) return undefined;
      const enabledOwned = serverBots(server).filter((bot) => bot.owner === props.accountId);
      if (enabledOwned.length === 0) return undefined;
      const preferred = props.preferredBotId;
      return (
        (preferred != null ? enabledOwned.find((bot) => bot.id === preferred) : undefined) ??
        enabledOwned.find((bot) => bot.primary === true) ??
        enabledOwned[0]
      );
    };
    return (
      <>
        <div class="added__row" data-server={server.server}>
          {rowContent({
            icon: () => null,
            glyph: "server",
            name: () => server.name,
            description: () => null,
            status: () => <ConnectionMark state={() => serverConnection(server)} />,
            update: () => false,
            bots: () => serverBots(server),
          })}
          <Button
            variant="ghost"
            class="plugin-row__action"
            ariaLabel={t("plugins.added.manageNamed", { name: server.name })}
            ariaExpanded={open()}
            disabled={props.busy}
            onClick={() => toggle("server", server.server)}
          />
        </div>
        <Show when={open()}>
          <div class="added__manage" data-manage-server={server.server}>
            <PluginConnection
              servers={[server]}
              accountId={props.accountId}
              isAdmin={props.isAdmin}
              busy={props.busy}
              onSignIn={props.onServerSignIn}
              onConnect={props.onServerConnect}
              onDisconnect={props.onServerDisconnect}
              onRetry={props.onServerRetry}
              onOAuthInfo={props.onServerOAuthInfo}
              onOAuthClientSet={props.onServerOAuthClientSet}
              onOAuthClientClear={props.onServerOAuthClientClear}
              signingInServer={props.signingInServer}
              signingInUrl={props.signingInUrl}
              signInFallback={props.signInFallback}
              onCancelSignIn={props.onCancelServerSignIn}
            />
            <PluginBotControls
              contents={{ servers: [{ server: server.server }], skills: [] }}
              bots={bots()}
              busy={props.busy}
              onSet={(bot, enabled) => props.onBotServer(bot, server.server, enabled)}
            />
            <Show when={tryBot()}>
              {(bot) => (
                <div class="added__try">
                  <Button
                    variant="quiet"
                    size="sm"
                    data-try-with-bot=""
                    disabled={props.busy}
                    onClick={() =>
                      props.onTryWithBot?.(
                        bot(),
                        t("plugins.tryWithBot.prompt", { name: server.name }),
                      )
                    }
                  >
                    {t("plugins.tryWithBot.action", {
                      bot: botDisplayName(bot(), props.bots, []),
                    })}
                  </Button>
                </div>
              )}
            </Show>
            <Show when={removableServer(server)}>
              <InlineConfirm
                armed={removeArmed()}
                label={t("common.remove")}
                ariaLabel={t("plugins.customMcp.removeNamed", { name: server.name })}
                confirmLabel={t("common.remove")}
                hint={t("plugins.customMcp.removeHint", { name: server.name })}
                disabled={props.busy}
                actionVariant="danger"
                actionSize="sm"
                onArm={() => setRemoveArmed(true)}
                onCancel={() => setRemoveArmed(false)}
                onConfirm={async () => {
                  const removed = await props.onServerRemove(server.server);
                  if (removed) {
                    setManaging(null);
                    setRemoveArmed(false);
                  }
                }}
              />
            </Show>
          </div>
        </Show>
      </>
    );
  }

  function skillRow(row: CustomSkillRow) {
    const skill = row.skill;
    const open = () => managing()?.kind === "skill" && managing()?.id === skill().id;
    const switchBots = () =>
      skill().library === "space" ? bots() : bots().filter((bot) => bot.id === skill().bot);
    return (
      <>
        <div class="added__row" data-skill={skill().id}>
          {rowContent({
            icon: () => null,
            glyph: "book",
            name: () => skill().name,
            description: () => skill().description,
            status: () => <StatePill state="idle" label={t("plugins.tab.added")} />,
            update: () => false,
            bots: () => skillUsers(skill()),
          })}
          <Button
            variant="ghost"
            class="plugin-row__action"
            ariaLabel={t("plugins.added.manageNamed", { name: skill().name })}
            ariaExpanded={open()}
            disabled={props.busy}
            onClick={() => toggle("skill", skill().id)}
          />
        </div>
        <Show when={open()}>
          <div class="added__manage" data-manage-skill={skill().id}>
            <Show when={removableSkill(skill())}>
              <Button
                variant="link"
                size="sm"
                ariaLabel={t("skills.editNamed", { name: skill().name })}
                onClick={(event) => editSkill(skill(), event.currentTarget)}
              >
                {t("skills.edit")}
              </Button>
            </Show>
            <Show when={skill().scripts.length > 0}>
              <div class="fact">
                <span class="fact__label">{t("skills.scriptFiles")}</span>
                <span class="fact__value mono">
                  {skill()
                    .scripts.map((script) => script.name)
                    .join(", ")}
                </span>
              </div>
            </Show>
            <Show when={editing() === skill().id}>
              <SkillEditor
                skill={skill()}
                read={props.skillDetails[skill().id]}
                busy={props.busy}
                error={props.skillUpdates[skill().id]?.error ?? null}
                onRetry={() => void props.onLoadSkill(skill().id, true)}
                onLoadScript={props.onLoadScript}
                onUpdate={props.onUpdateSkill}
                onClose={closeEditor}
              />
            </Show>
            <PluginBotControls
              contents={{ servers: [], skills: [{ skill: skill().id }] }}
              bots={switchBots()}
              busy={props.busy}
              onSet={(bot, enabled) => props.onBotSkill(bot, skill().id, enabled)}
            />
            <Show when={removableSkill(skill())}>
              <InlineConfirm
                armed={removeArmed()}
                label={t("common.remove")}
                ariaLabel={t("skills.removeNamed", { name: skill().name })}
                confirmLabel={t("common.remove")}
                hint={t("plugins.customSkill.removeHint", { name: skill().name })}
                disabled={props.busy}
                actionVariant="danger"
                actionSize="sm"
                onArm={() => setRemoveArmed(true)}
                onCancel={() => setRemoveArmed(false)}
                onConfirm={async () => {
                  const removed = await props.onSkillRemove(skill().id);
                  if (removed) {
                    setManaging(null);
                    setRemoveArmed(false);
                  }
                }}
              />
            </Show>
          </div>
        </Show>
      </>
    );
  }

  function dedicatedSection() {
    return (
      <div class="library added added--dedicated" data-plugins-tab="added">
        <Show
          when={!loading()}
          fallback={<LoadingState class="library__loading" label={t("library.loading")} />}
        >
          <Show
            when={totalAdded() > 0}
            fallback={
              <Show when={props.error === null}>
                <EmptyState
                  class="added__empty-line"
                  size="sm"
                  align="start"
                  title={t("plugins.added.empty")}
                  action={
                    <Button variant="quiet" size="sm" onClick={props.onDiscover}>
                      {t("plugins.added.discover")}
                    </Button>
                  }
                />
              </Show>
            }
          >
            <Show when={!anyShown() && filtered()}>
              <EmptyState
                class="added__no-match"
                live
                align="start"
                title={t("plugins.added.noMatch")}
                action={
                  <Button variant="quiet" size="sm" onClick={clearFilters}>
                    {t("browse.filter.clear")}
                  </Button>
                }
              />
            </Show>

            <Show when={shownPackages().length > 0}>
              <section
                class="added__group"
                data-group="packages"
                aria-label={t("plugins.installed")}
              >
                <div class="added__group-head">
                  <h2>
                    {t("plugins.installed")}
                    <Badge class="added__count" tone="subtle" count={shownPackages().length} />
                  </h2>
                </div>
                <For each={shownPackages()}>{(pkg) => packageRow(pkg)}</For>
              </section>
            </Show>
            <Show when={shownServers().length > 0}>
              <section
                class="added__group"
                data-group="direct"
                aria-label={t("plugins.customMcp.title")}
              >
                <div class="added__group-head">
                  <h2>
                    {t("plugins.customMcp.title")}
                    <Badge class="added__count" tone="subtle" count={shownServers().length} />
                  </h2>
                </div>
                <For each={shownServers()}>{(server) => serverRow(server)}</For>
              </section>
            </Show>
            <Show when={shownSkillRows().length > 0}>
              <section
                class="added__group"
                data-group="skills"
                aria-label={t("plugins.customSkill.title")}
              >
                <div class="added__group-head">
                  <h2>
                    {t("plugins.customSkill.title")}
                    <Badge class="added__count" tone="subtle" count={shownSkillRows().length} />
                  </h2>
                </div>
                <For each={shownSkillRows()}>{(row) => skillRow(row)}</For>
              </section>
            </Show>
          </Show>
        </Show>
      </div>
    );
  }

  return dedicatedSection();
}
