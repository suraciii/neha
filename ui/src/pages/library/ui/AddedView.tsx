import type { Accessor } from "solid-js";
import { createEffect, createSignal, For, Show } from "solid-js";
import type {
  Bot,
  InstalledPackage,
  McpServer,
  PackageBrowseView,
  Skill,
  SkillUpdateInput,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SkillDetailRead, SkillUpdateRead } from "../model/capabilities";
import type { ServerOAuthInfo } from "../model/library";
import {
  botsUsingPackage,
  ownedBots,
  packageConnection,
  packageServerIds,
  serverConnection,
} from "../model/selectors";
import { packageDescription } from "../model/text";
import ConnectionMark from "./ConnectionMark";
import PluginBotControls from "./PluginBotControls";
import PluginConnection from "./PluginConnection";
import SkillEditor from "./SkillEditor";

export interface AddedViewProps {
  accountId: string;
  isAdmin: boolean;
  members: number;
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

// Added is one list of packages plus the custom MCP servers and Skills that
// exist. Each kind appears only when it has rows, and management opens in place.
export default function AddedView(props: AddedViewProps) {
  const [managing, setManaging] = createSignal<{ kind: "server" | "skill"; id: string } | null>(
    null,
  );
  const [removeArmed, setRemoveArmed] = createSignal(false);
  const [editing, setEditing] = createSignal<string | null>(null);
  let editTrigger: HTMLElement | null = null;
  // Solid's For keys by object identity. A stable wrapper per Skill id keeps the
  // row and its editor mounted while the accessor publishes each fresh summary.
  const customSkillRows = new Map<string, CustomSkillRow>();
  const directServers = () => props.servers.filter((server) => server.plugin == null);
  const customSkills = () => props.skills.filter((skill) => skill.plugin == null);
  const skillRows = () =>
    customSkills().map((skill) => {
      const held = customSkillRows.get(skill.id);
      if (held !== undefined) {
        return held;
      }
      const [read, write] = createSignal(skill);
      const row: CustomSkillRow = { id: skill.id, skill: read, setSkill: write };
      customSkillRows.set(skill.id, row);
      return row;
    });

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
  const bots = () => ownedBots(props.bots, props.accountId);
  const empty = () =>
    props.packages.length === 0 && directServers().length === 0 && customSkills().length === 0;
  const loading = () =>
    props.busy &&
    props.packages.length === 0 &&
    props.servers.length === 0 &&
    props.skills.length === 0;
  const removableServer = (server: McpServer) =>
    server.by === props.accountId || (props.isAdmin && server.scope === "space");
  const removableSkill = (skill: Skill) =>
    skill.library === "space" ? props.isAdmin : bots().some((bot) => bot.id === skill.bot);

  createEffect(
    () => [props.capabilityRevision, editing(), props.onLoadSkill] as const,
    ([, skill, loadSkill], previous) => {
      if (skill !== null) void loadSkill(skill, previous !== undefined);
    },
  );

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

  function packageRow(pkg: InstalledPackage) {
    const entry = () => props.browse?.packages.find((known) => known.name === pkg.name);
    const count = () => botsUsingPackage(pkg, props.bots).length;
    return (
      <div class="library__row" data-package={pkg.plugin}>
        <Show
          when={entry()?.icon}
          fallback={
            <span class="plugin-row__glyph" aria-hidden="true">
              <Icon name="server" size="md" />
            </span>
          }
        >
          {(icon) => <img class="plugin-row__icon" src={icon()} alt="" />}
        </Show>
        <div class="library__server">
          <div class="library__name">
            <h3>{pkg.name}</h3>
          </div>
          <Show when={packageDescription(pkg.name, entry()?.description ?? null)}>
            {(description) => <p class="library__description">{description()}</p>}
          </Show>
          <div class="plugin-row__meta">
            <ConnectionMark state={() => packageConnection(packageServers(pkg))} />
            <span class="muted">{botCount(count())}</span>
            <Show when={!pkg.enabled}>
              <span class="badge">{t("package.disabled")}</span>
            </Show>
          </div>
        </div>
        <div class="library__actions">
          <button
            class="plugin-row__action"
            type="button"
            disabled={props.busy}
            onClick={() => run(() => props.onPackageOpen(pkg.plugin))}
          >
            {t("plugins.manage")}
          </button>
        </div>
      </div>
    );
  }

  function serverRow(server: McpServer) {
    const open = () => managing()?.kind === "server" && managing()?.id === server.server;
    const count = () =>
      botsUsingPackage({ servers: [{ server: server.server }], skills: [] }, props.bots).length;
    return (
      <>
        <div class="library__row" data-server={server.server}>
          <div class="plugin-row__glyph" aria-hidden="true">
            <Icon name="server" size="md" />
          </div>
          <div class="library__server">
            <div class="library__name">
              <h3>{server.name}</h3>
            </div>
            <div class="plugin-row__meta">
              <ConnectionMark
                state={() => (server.connected ? "connected" : serverConnection(server))}
              />
              <span class="muted">{botCount(count())}</span>
            </div>
          </div>
          <div class="library__actions">
            <button
              class="plugin-row__action"
              type="button"
              aria-expanded={open() ? "true" : "false"}
              disabled={props.busy}
              onClick={() => toggle("server", server.server)}
            >
              {t("plugins.manage")}
            </button>
          </div>
        </div>
        <Show when={open()}>
          <div class="plugin-manage" data-manage-server={server.server}>
            <PluginConnection
              servers={[server]}
              accountId={props.accountId}
              isAdmin={props.isAdmin}
              members={props.members}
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
                actionClass="btn btn--danger btn--compact"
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
    const skillBots = () =>
      skill().library === "space" ? bots() : bots().filter((bot) => bot.id === skill().bot);
    const count = () =>
      botsUsingPackage({ servers: [], skills: [{ skill: skill().id }] }, props.bots).length;
    return (
      <>
        <div class="library__row" data-skill={skill().id}>
          <div class="plugin-row__glyph" aria-hidden="true">
            <Icon name="book" size="md" />
          </div>
          <div class="library__server">
            <div class="library__name">
              <h3>{skill().name}</h3>
            </div>
            <p class="library__description">{skill().description}</p>
            <span class="muted">{botCount(count())}</span>
          </div>
          <div class="library__actions">
            <button
              class="plugin-row__action"
              type="button"
              aria-expanded={open() ? "true" : "false"}
              disabled={props.busy}
              onClick={() => toggle("skill", skill().id)}
            >
              {t("plugins.manage")}
            </button>
          </div>
        </div>
        <Show when={open()}>
          <div class="plugin-manage" data-manage-skill={skill().id}>
            <Show when={removableSkill(skill())}>
              <button
                class="link-btn"
                type="button"
                aria-label={t("skills.editNamed", { name: skill().name })}
                onClick={(event) => editSkill(skill(), event.currentTarget)}
              >
                {t("skills.edit")}
              </button>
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
              bots={skillBots()}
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
                actionClass="btn btn--danger btn--compact"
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

  return (
    <div class="library" data-plugins-tab="added">
      <Show when={props.error}>
        <p class="banner banner--error" role="alert">
          <Icon name="alert" size="sm" />
          {props.error}
        </p>
      </Show>
      <Show
        when={!loading()}
        fallback={<p class="muted library__loading">{t("library.loading")}</p>}
      >
        <Show when={empty()} fallback={null}>
          <p class="muted browse__empty">{t("plugins.added.empty")}</p>
        </Show>
        <Show when={props.packages.length > 0}>
          <section class="library__group" data-group="packages" aria-label={t("plugins.packages")}>
            <div class="library-section__head">
              <h2>{t("plugins.packages")}</h2>
            </div>
            <For each={props.packages}>{(pkg) => packageRow(pkg)}</For>
          </section>
        </Show>
        <Show when={directServers().length > 0}>
          <section
            class="library__group"
            data-group="direct"
            aria-label={t("plugins.customMcp.title")}
          >
            <div class="library-section__head">
              <h2>{t("plugins.customMcp.title")}</h2>
            </div>
            <For each={directServers()}>{(server) => serverRow(server)}</For>
          </section>
        </Show>
        <Show when={customSkills().length > 0}>
          <section
            class="library__group"
            data-group="skills"
            aria-label={t("plugins.customSkill.title")}
          >
            <div class="library-section__head">
              <h2>{t("plugins.customSkill.title")}</h2>
            </div>
            <For each={skillRows()}>{(row) => skillRow(row)}</For>
          </section>
        </Show>
      </Show>
    </div>
  );
}
