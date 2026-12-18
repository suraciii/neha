import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  Bot,
  InstalledPackage,
  McpServer,
  PackageBrowseView,
  Skill,
  SkillUpdateInput,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computerIdentity";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Select } from "@/shared/ui/Field";
import Icon, { type IconName } from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SearchInput from "@/shared/ui/SearchInput";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill from "@/shared/ui/StatePill";
import { addedMatches, browseEntryFor, matchesAdded } from "../model/addedFilter";
import { type BrowseFilter, browseFilterStart } from "../model/browseFilter";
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
  members: number;
  // A one-person Local Deployment never offers a Space credential scope.
  soloLocal?: boolean;
  bots: Bot[];
  packages: InstalledPackage[];
  servers: McpServer[];
  skills: Skill[];
  browse: PackageBrowseView | null;
  busy: boolean;
  error: string | null;
  scope: "space" | "user";
  onScopeChange: (scope: "space" | "user") => void;
  onPackageOpen: (plugin: string) => Promise<void>;
  onServerConnect: (server: string, token: string, scope: "space" | "user") => Promise<void>;
  onServerSignIn: (server: string, scope: "space" | "user") => Promise<void>;
  onServerRetry: (server: string) => Promise<void>;
  onServerRemove: (server: string) => Promise<boolean>;
  onServerOAuthInfo: (server: string, refresh?: boolean) => Promise<ServerOAuthInfo | null>;
  onServerOAuthClientSet: (
    server: string,
    clientId: string,
    clientSecret: string | null,
    scopes: string | null,
    authMethod: OAuthAuthMethod,
    sendResource: boolean,
  ) => Promise<boolean>;
  onServerOAuthClientClear: (server: string) => Promise<boolean>;
  onBotServer: (bot: string, server: string, enabled: boolean) => Promise<boolean>;
  onSkillRemove: (skill: string) => Promise<boolean>;
  onBotSkill: (bot: string, skill: string, enabled: boolean) => Promise<boolean>;
  skillDetails: Record<string, SkillDetailRead>;
  skillUpdates: Record<string, SkillUpdateRead>;
  capabilityRevision: number;
  onLoadSkill: (skill: string, refresh?: boolean) => Promise<void>;
  onLoadScript: (skill: string, script: string) => Promise<string>;
  onUpdateSkill: (input: SkillUpdateInput) => Promise<boolean>;
  // Present on Discover: Added becomes the compact overview of the same filter.
  // Absent on the Added screen, which keeps the full management surface.
  overview?: BrowseFilter;
  onManage?: () => void;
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
  signIn?: () => boolean;
  onSignIn?: () => void;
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
          <span
            class="added__stack"
            aria-hidden="true"
            title={props
              .bots()
              .map((bot) => bot.name)
              .join(", ")}
          >
            <For each={props.bots().slice(0, 4)}>
              {(bot) => <BotAvatar name={bot.name} picture={bot.picture} />}
            </For>
          </span>
          <span class="added__bots">{botCount(props.bots().length)}</span>
        </Show>
        <Show when={props.bots().length === 0 && props.signIn?.() !== true}>
          <span class="added__bots added__bots--none">{t("plugins.added.unused")}</span>
        </Show>
      </span>
      <Show
        when={props.signIn?.() === true}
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
          ariaLabel={t("plugins.tools.signInNamed", { name: props.name() })}
          disabled={props.disabled?.() === true}
          onClick={() => props.onSignIn?.()}
        >
          {t("integrations.signIn")}
        </Button>
      </Show>
    </>
  );
}

// Added is the installed list: packages, plus the custom MCP servers and Skills
// that exist. On Discover it is one compact overview section narrowed by the
// directory filter; on its own screen it keeps search, the Bot filter, and every
// custom edit, connection, and removal control in place.
export default function AddedView(props: AddedViewProps) {
  const [managing, setManaging] = createSignal<{ kind: "server" | "skill"; id: string } | null>(
    null,
  );
  const [removeArmed, setRemoveArmed] = createSignal(false);
  const [editing, setEditing] = createSignal<string | null>(null);
  const [query, setQuery] = createSignal("");
  const [botFilter, setBotFilter] = createSignal("all");
  let editTrigger: HTMLElement | null = null;
  let searchInput: HTMLInputElement | undefined;
  // Solid's For keys by object identity. A stable wrapper per Skill id keeps the
  // row and its editor mounted while the accessor publishes each fresh summary.
  const customSkillRows = new Map<string, CustomSkillRow>();
  const bots = () => ownedBots(props.bots, props.accountId);
  const directServers = () => props.servers.filter((server) => server.plugin == null);
  const customSkills = () => props.skills.filter((skill) => skill.plugin == null);
  const overview = () => props.overview !== undefined;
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

  // A package's server leaves with its package; a row for one never offers a
  // standalone removal the backend refuses.
  const removableServer = (server: McpServer) =>
    server.plugin == null &&
    (server.by === props.accountId || (props.isAdmin && server.scope === "space"));
  const removableSkill = (skill: Skill) =>
    skill.plugin == null &&
    (skill.library === "space" ? props.isAdmin : bots().some((bot) => bot.id === skill.bot));

  const searchFilter = (): BrowseFilter => ({ query: query(), source: "all", category: "all" });
  const matchesPackageSearch = (pkg: InstalledPackage) =>
    matchesAdded(
      browseEntryFor(pkg, props.browse),
      [pkg.name, displayPackageName(pkg.name, pkg.source)],
      props.browse,
      searchFilter(),
    );
  const matchesItemSearch = (fields: (string | null | undefined)[]) =>
    matchesAdded(null, fields, props.browse, searchFilter());

  function usedBy(users: Bot[]): boolean {
    const choice = botFilter();
    if (choice === "all") return true;
    if (choice === "none") return users.length === 0;
    return users.some((bot) => bot.id === choice);
  }

  const packageBots = (pkg: InstalledPackage) => botsUsingPackage(pkg, props.bots);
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

  const overviewMatch = createMemo(() =>
    addedMatches(
      props.packages,
      props.servers,
      props.skills,
      props.browse,
      props.overview ?? browseFilterStart,
    ),
  );
  const overviewSkillRows = createMemo(() => rowsFor(overviewMatch().skills));
  const overviewCount = () => {
    const matched = overviewMatch();
    return matched.packages.length + matched.servers.length + matched.skills.length;
  };
  const overviewVisible = () => !loading() && (overviewCount() > 0 || totalAdded() === 0);

  function clearFilters() {
    setQuery("");
    setBotFilter("all");
    queueMicrotask(() => searchInput?.focus());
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

  function packageServers(pkg: InstalledPackage): McpServer[] {
    const ids = new Set(packageServerIds(pkg));
    return props.servers.filter((server) => ids.has(server.server));
  }

  function packageRow(pkg: InstalledPackage, compact: boolean) {
    const entry = () => browseEntryFor(pkg, props.browse);
    const connection = () => packageConnection(packageServers(pkg));
    const status = () => {
      if (!pkg.enabled) return <StatePill state="idle" label={t("package.disabled")} />;
      if (connection() === "none") {
        return <StatePill state="idle" label={t("plugins.tab.added")} />;
      }
      return <ConnectionMark state={connection} />;
    };
    const signIn = () => compact && pkg.enabled && connection() === "auth_required";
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
          signIn,
          onSignIn: () => run(() => props.onPackageOpen(pkg.plugin)),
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

  function serverRow(server: McpServer, compact: boolean) {
    const open = () => managing()?.kind === "server" && managing()?.id === server.server;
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
            ariaExpanded={compact ? undefined : open()}
            disabled={compact ? props.busy || props.onManage === undefined : props.busy}
            onClick={() => {
              if (compact) {
                props.onManage?.();
                return;
              }
              toggle("server", server.server);
            }}
          />
        </div>
        <Show when={!compact && open()}>
          <div class="added__manage" data-manage-server={server.server}>
            <PluginConnection
              servers={[server]}
              accountId={props.accountId}
              isAdmin={props.isAdmin}
              members={props.members}
              soloLocal={props.soloLocal}
              busy={props.busy}
              scope={props.scope}
              onScopeChange={props.onScopeChange}
              onSignIn={props.onServerSignIn}
              onConnect={props.onServerConnect}
              onRetry={props.onServerRetry}
              onOAuthInfo={props.onServerOAuthInfo}
              onOAuthClientSet={props.onServerOAuthClientSet}
              onOAuthClientClear={props.onServerOAuthClientClear}
            />
            <PluginBotControls
              contents={{ servers: [{ server: server.server }], skills: [] }}
              bots={bots()}
              busy={props.busy}
              onSet={(bot, enabled) => props.onBotServer(bot, server.server, enabled)}
            />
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

  function skillRow(row: CustomSkillRow, compact: boolean) {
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
            ariaExpanded={compact ? undefined : open()}
            disabled={compact ? props.busy || props.onManage === undefined : props.busy}
            onClick={() => {
              if (compact) {
                props.onManage?.();
                return;
              }
              toggle("skill", skill().id);
            }}
          />
        </div>
        <Show when={!compact && open()}>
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

  function overviewSection() {
    return (
      <Show when={overviewVisible()}>
        <section
          class="added added--overview"
          data-added-overview
          aria-label={t("plugins.tab.added")}
        >
          <div class="added__head">
            <h2>
              {t("plugins.tab.added")}
              <Badge class="added__count" tone="subtle" count={overviewCount()} />
            </h2>
            <Button
              variant="ghost"
              size="sm"
              class="added__manage-button"
              data-plugins-tab-button="added"
              ariaLabel={t("plugins.managePlugins")}
              iconEnd="chevron-right"
              disabled={props.onManage === undefined}
              onClick={() => props.onManage?.()}
            >
              {t("plugins.manage")}
            </Button>
          </div>
          <div class="added__list">
            <For each={overviewMatch().packages}>{(pkg) => packageRow(pkg, true)}</For>
            <For each={overviewMatch().servers}>{(server) => serverRow(server, true)}</For>
            <For each={overviewSkillRows()}>{(row) => skillRow(row, true)}</For>
          </div>
        </section>
      </Show>
    );
  }

  function dedicatedSection() {
    return (
      <div class="library added added--dedicated" data-plugins-tab="added">
        <Show when={props.error}>
          <Banner tone="error" role="alert">
            {props.error}
          </Banner>
        </Show>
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
                />
              </Show>
            }
          >
            <div class="added__toolbar">
              <SearchInput
                ref={(element) => {
                  searchInput = element;
                }}
                class="added__search"
                name="added_search"
                spellcheck={false}
                ariaLabel={t("plugins.added.search")}
                placeholder={t("plugins.added.search")}
                clearLabel={t("browse.search.clear")}
                value={query()}
                onInput={setQuery}
              />
              <Select
                class="added__select"
                name="added_bot"
                ariaLabel={t("plugins.added.filterBot")}
                value={botFilter()}
                onChange={(event) => setBotFilter(event.currentTarget.value)}
              >
                <option value="all">{t("plugins.added.filter.all")}</option>
                <For each={props.bots}>
                  {(bot) => <option value={bot.id}>{botDisplayName(bot, props.bots, [])}</option>}
                </For>
                <option value="none">{t("plugins.added.filter.none")}</option>
              </Select>
            </div>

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
                aria-label={t("plugins.packages")}
              >
                <div class="added__group-head">
                  <h2>
                    {t("plugins.packages")}
                    <Badge class="added__count" tone="subtle" count={shownPackages().length} />
                  </h2>
                </div>
                <For each={shownPackages()}>{(pkg) => packageRow(pkg, false)}</For>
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
                <For each={shownServers()}>{(server) => serverRow(server, false)}</For>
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
                <For each={shownSkillRows()}>{(row) => skillRow(row, false)}</For>
              </section>
            </Show>
          </Show>
        </Show>
      </div>
    );
  }

  return (
    <>
      <Show when={overview()}>{overviewSection()}</Show>
      <Show when={!overview()}>{dedicatedSection()}</Show>
    </>
  );
}
