// The Bot settings' Tools page: the installed packages, standalone MCP servers,
// and Skills the owner toggles for this Bot, the Computer's own MCP servers, and
// the Vault entries the Bot's tools read.
import type { Accessor } from "solid-js";
import { For, Show } from "solid-js";
import type { Bot, InstalledPlugin } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  computerDisplayName,
  supportsComputerMcp as computerSupportsMcp,
  mcpConfigErrorText,
  mcpStateKey,
  mcpToolsLabel,
} from "@/shared/lib/computers";
import Button from "@/shared/ui/Button";
import Row from "@/shared/ui/DetailRow";
import StatePill from "@/shared/ui/StatePill";
import SwitchControl from "@/shared/ui/Switch";
import type {
  BotPanelActionsPort,
  BotPanelBotPort,
  BotPanelNavPort,
  BotPanelWorkspacePort,
} from "./ports";
import VaultTab from "./VaultTab";
import "./BotToolsTab.css";

interface BotToolsTabProps {
  // The panel's ports: the Bot's lists, the Space catalogs, and the writes.
  bot: BotPanelBotPort;
  workspace: BotPanelWorkspacePort;
  actions: BotPanelActionsPort;
  nav: BotPanelNavPort;
  // The panel's Show callback: the Bot whose Tools page this is.
  current: Accessor<Bot>;
}

export default function BotToolsTab(props: BotToolsTabProps) {
  const isOwner = () => {
    const known = props.bot.bot();
    return known !== null && known.owner === props.workspace.account().id;
  };

  // The skills and MCP servers the Bot has enabled, named by the Space's lists.
  // A name the Space no longer lists keeps its identifier rather than vanishing.
  const skillNames = () =>
    (props.current()?.skills ?? []).map(
      (id) => props.bot.skills().find((known) => known.id === id)?.name ?? id,
    );
  const mcpNames = () =>
    (props.current()?.mcps ?? []).map(
      (id) => props.bot.mcps().find((known) => known.server === id)?.name ?? id,
    );
  // The Computer's own local MCP servers, when its daemon reported any or
  // refused its configuration. The server rows stay on that machine; Tools
  // names them quietly beside the Space's own plugins and links to the machine.
  const computerMcpServers = () => props.bot.computer()?.mcp_servers ?? [];
  const computerMcpError = () => {
    const error = props.bot.computer()?.mcp_error;
    return error !== undefined && error !== "" ? mcpConfigErrorText(error) : null;
  };
  const computerMcpName = () => {
    const current = props.bot.computer();
    return current === null ? "" : computerDisplayName(current, props.bot.computers());
  };
  const hasComputerMcp = () =>
    props.bot.computer() !== null &&
    (computerMcpServers().length > 0 || computerMcpError() !== null);
  const supportsComputerMcp = () => {
    const current = props.bot.computer();
    if (current === null || !isOwner() || current.owner !== props.workspace.account().id)
      return false;
    return computerSupportsMcp(current, props.bot.computeSupported() === true);
  };
  const showComputerMcp = () =>
    props.bot.computer() !== null &&
    (hasComputerMcp() || (supportsComputerMcp() && props.nav.openComputerSettings !== undefined));

  const installedPackages = () => props.bot.packages() ?? [];
  const standaloneMcps = () => props.bot.mcps().filter((server) => server.plugin == null);
  const standaloneSkills = () =>
    props.bot
      .skills()
      .filter(
        (skill) =>
          skill.plugin == null && (skill.library === "space" || skill.bot === props.current()?.id),
      );
  const hasToggleableTools = () =>
    installedPackages().length > 0 || standaloneMcps().length > 0 || standaloneSkills().length > 0;

  function packageServerIdsOf(pkg: InstalledPlugin): string[] {
    return pkg.servers.map((entry) => entry.server);
  }
  function packageSkillIdsOf(pkg: InstalledPlugin): string[] {
    return pkg.skills.map((entry) => entry.skill);
  }
  function botUsesPackage(bot: Bot, pkg: InstalledPlugin): boolean {
    const servers = packageServerIdsOf(pkg);
    const skills = packageSkillIdsOf(pkg);
    if (servers.length === 0 && skills.length === 0) return false;
    return (
      servers.every((id) => bot.mcps.includes(id)) && skills.every((id) => bot.skills.includes(id))
    );
  }
  function packageSummaryOf(pkg: InstalledPlugin): string {
    const serverNames = pkg.servers.map(
      (entry) =>
        props.bot.mcps().find((known) => known.server === entry.server)?.name ?? entry.name,
    );
    const skillNamesInPkg = pkg.skills.map(
      (entry) => props.bot.skills().find((known) => known.id === entry.skill)?.name ?? entry.name,
    );
    return [...serverNames, ...skillNamesInPkg].join(", ");
  }
  function packageConnectionIssue(
    pkg: InstalledPlugin,
  ): "auth_required" | "failed" | "not_connected" | null {
    const ids = new Set(packageServerIdsOf(pkg));
    let sawFailed = false;
    let sawNotConnected = false;
    for (const server of props.bot.mcps()) {
      if (!ids.has(server.server) || server.connected) continue;
      if (server.reason === "auth_required") return "auth_required";
      if (server.reason === "failed" || server.reason === "unreachable") sawFailed = true;
      else sawNotConnected = true;
    }
    if (sawFailed) return "failed";
    return sawNotConnected ? "not_connected" : null;
  }

  return (
    <>
      <section class="bot-section" aria-label={t("bot.settings.tools")}>
        <h2 class="bot-section__title">{t("bot.settings.tools")}</h2>
        <p class="bot-section__note">
          {t("bot.settings.tools.note", { name: props.current().name })}
        </p>
        {/* The skills and MCP servers are the owner's library
                        reads, so another User sees no rows that would say
                        nothing. */}
        <Show when={isOwner()}>
          <h3 class="bot-section__sub">{t("bot.info.tools")}</h3>
          <Show
            when={props.actions.setBotTools !== undefined && hasToggleableTools()}
            fallback={
              <Show
                when={props.actions.setBotTools === undefined}
                fallback={<p class="bot-section__note">{t("bot.tools.empty")}</p>}
              >
                <div class="detail-list">
                  <Row label={t("bot.info.skills")}>
                    <Show
                      when={skillNames().length > 0}
                      fallback={<span>{t("bot.info.skills.none")}</span>}
                    >
                      <span>{skillNames().join(", ")}</span>
                    </Show>
                  </Row>
                  <Row label={t("bot.info.mcps")}>
                    <Show
                      when={mcpNames().length > 0}
                      fallback={<span>{t("bot.info.mcps.none")}</span>}
                    >
                      <span>{mcpNames().join(", ")}</span>
                    </Show>
                  </Row>
                </div>
              </Show>
            }
          >
            <ul class="bot-tools__list" data-bot-tools-list="">
              <For each={installedPackages()}>
                {(pkg) => {
                  const servers = () => packageServerIdsOf(pkg);
                  const skills = () => packageSkillIdsOf(pkg);
                  const enabled = () => botUsesPackage(props.current(), pkg);
                  const issue = () => (pkg.enabled ? packageConnectionIssue(pkg) : null);
                  const hasComponents = () => servers().length > 0 || skills().length > 0;
                  return (
                    <li class="bot-tools__row" data-bot-tool-package={pkg.plugin}>
                      <div class="bot-tools__copy">
                        <span class="bot-tools__name">{pkg.name}</span>
                        <Show when={packageSummaryOf(pkg) !== ""}>
                          <span class="bot-tools__meta">{packageSummaryOf(pkg)}</span>
                        </Show>
                        <Show when={!pkg.enabled}>
                          <StatePill state="idle" label={t("plugin.disabled")} />
                        </Show>
                        <Show when={issue() !== null}>
                          <StatePill
                            state={
                              issue() === "auth_required"
                                ? "attention"
                                : issue() === "failed"
                                  ? "failed"
                                  : "idle"
                            }
                            label={
                              issue() === "auth_required"
                                ? t("plugins.connection.authRequired")
                                : issue() === "failed"
                                  ? t("plugins.connection.failed")
                                  : t("plugins.connection.notConnected")
                            }
                          />
                        </Show>
                      </div>
                      <Show when={hasComponents()}>
                        <SwitchControl
                          checked={enabled()}
                          disabled={props.bot.busy() || !pkg.enabled}
                          ariaLabel={pkg.name}
                          onChange={(next) =>
                            void props.actions.setBotTools?.(servers(), skills(), next)
                          }
                        />
                      </Show>
                    </li>
                  );
                }}
              </For>
              <For each={standaloneMcps()}>
                {(server) => {
                  const enabled = () => props.current().mcps.includes(server.server);
                  return (
                    <li class="bot-tools__row" data-bot-tool-server={server.server}>
                      <div class="bot-tools__copy">
                        <span class="bot-tools__name">{server.name}</span>
                        <Show when={!server.connected}>
                          <StatePill
                            state={
                              server.reason === "auth_required"
                                ? "attention"
                                : server.reason === "failed" || server.reason === "unreachable"
                                  ? "failed"
                                  : "idle"
                            }
                            label={
                              server.reason === "auth_required"
                                ? t("plugins.connection.authRequired")
                                : server.reason === "failed" || server.reason === "unreachable"
                                  ? t("plugins.connection.failed")
                                  : t("plugins.connection.notConnected")
                            }
                          />
                        </Show>
                      </div>
                      <SwitchControl
                        checked={enabled()}
                        disabled={props.bot.busy()}
                        ariaLabel={server.name}
                        onChange={(next) =>
                          void props.actions.setBotTools?.([server.server], [], next)
                        }
                      />
                    </li>
                  );
                }}
              </For>
              <For each={standaloneSkills()}>
                {(skill) => {
                  const enabled = () => props.current().skills.includes(skill.id);
                  return (
                    <li class="bot-tools__row" data-bot-tool-skill={skill.id}>
                      <div class="bot-tools__copy">
                        <span class="bot-tools__name">{skill.name}</span>
                      </div>
                      <SwitchControl
                        checked={enabled()}
                        disabled={props.bot.busy()}
                        ariaLabel={skill.name}
                        onChange={(next) => void props.actions.setBotTools?.([], [skill.id], next)}
                      />
                    </li>
                  );
                }}
              </For>
            </ul>
          </Show>
          <Button
            variant="link"
            onClick={() => props.nav.managePlugins(hasToggleableTools() ? "added" : "discover")}
          >
            {t("plugins.managePlugins")}
          </Button>
        </Show>
        <Show when={showComputerMcp() && props.bot.computer()}>
          {(computer) => (
            <section
              class="bot-tools-computer"
              aria-label={t("bot.tools.computer.title", {
                computer: computerMcpName(),
              })}
            >
              <h3 class="bot-section__sub">
                {t("bot.tools.computer.title", { computer: computerMcpName() })}
              </h3>
              <Show
                when={computerMcpServers().length > 0}
                fallback={
                  <Show when={computerMcpError() === null}>
                    <p class="bot-section__note">
                      {t("bot.tools.computer.empty", {
                        computer: computerMcpName(),
                      })}
                    </p>
                  </Show>
                }
              >
                <p class="bot-section__note">{t("bot.tools.computer.note")}</p>
                <ul class="bot-tools-computer__list">
                  <For each={computerMcpServers()}>
                    {(server) => (
                      <li class="bot-tools-computer__row">
                        <span class="bot-tools-computer__name">{server.name}</span>
                        <span class={`bot-tools-computer__state is-${server.state}`}>
                          {t(mcpStateKey(server.state))}
                        </span>
                        <span class="bot-tools-computer__tools">
                          {mcpToolsLabel(server.tool_count)}
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
              <Show when={computerMcpError()}>
                {(error) => (
                  <p class="bot-tools-computer__error" role="alert">
                    {error()}
                  </p>
                )}
              </Show>
              <Show when={props.nav.openComputerSettings}>
                {(open) => (
                  <Button
                    variant="link"
                    class="bot-tools-computer__open"
                    onClick={() => open()(computer().id)}
                  >
                    {t("bot.tools.computer.open", {
                      computer: computerMcpName(),
                    })}
                  </Button>
                )}
              </Show>
            </section>
          )}
        </Show>
      </section>
      {/* The Vault is read when the page opens, so a page the
                      reader is not looking at asks the Space for nothing. It
                      follows Vault changes while it stays open. */}
      <VaultTab
        commands={props.workspace.commands}
        bot={props.current}
        computers={props.bot.computers()}
        vaultEvents={props.bot.vaultEvents}
      />
    </>
  );
}
