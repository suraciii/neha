// Read-only facts of one Computer: its Working Directory and SSH access when
// the detail page does not already show them, and the MCP servers its daemon
// reported with their state and last known tool count.
import { For, Show } from "solid-js";
import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import { mcpStateKey, sshAccess, workspaceOf } from "./presentation";

interface ComputerInfoSectionProps {
  computer: Computer;
}

export default function ComputerInfoSection(props: ComputerInfoSectionProps) {
  // Read the parent's Computer through an accessor so the detail follows a
  // refreshed record instead of pinning the first object it was rendered with.
  const computer = () => props.computer;

  function renderFacts() {
    // A Local Computer's working directory is its own row above; Details keeps
    // the workspace only for Hosted and SSH Computers so the path appears once.
    const showsWorkspace = () => computer().kind !== "local" && computer().workspace.trim() !== "";
    return (
      <Show when={computer().kind === "ssh" || showsWorkspace()}>
        <Disclosure
          class="computer-device__details"
          summary={
            <>
              <Icon name="info" size="sm" />
              <span>{t("settings.computers.details")}</span>
            </>
          }
        >
          <div class="computer-device__facts">
            <Show when={showsWorkspace()}>
              <DetailRow label={t("bot.computer.workspace")}>
                <span class="mono">{workspaceOf(computer())}</span>
              </DetailRow>
            </Show>
            <Show when={computer().kind === "ssh"}>
              <DetailRow label={t("computer.appControl.access")}>{sshAccess(computer())}</DetailRow>
            </Show>
          </div>
        </Disclosure>
      </Show>
    );
  }

  // The Computer MCP servers this machine reported are read-only here: their
  // commands and environment stay on the owner's machine. The row names each
  // server, its state, and its last known tool count. An absent list means the
  // server list was not reported (offline, older daemon, or another owner's
  // machine); a known empty list means the machine configured none.
  function renderMcpServers() {
    const servers = () => computer().mcp_servers;
    return (
      <Show when={computer().kind !== "ssh"}>
        <section class="computer-mcp" aria-label={t("settings.computers.mcp.title")}>
          <div class="computer-mcp__head">
            <h3 class="computer-mcp__title">{t("settings.computers.mcp.title")}</h3>
            <span class="computer-mcp__badge">{t("settings.computers.mcp.readOnly")}</span>
          </div>
          <p class="computer-mcp__hint">{t("settings.computers.mcp.hint")}</p>
          <Show when={computer().mcp_error}>
            {(error) => (
              <p class="computer-mcp__error" role="alert">
                {t("settings.computers.mcp.configError", { error: error() })}
              </p>
            )}
          </Show>
          <Show
            when={servers()}
            fallback={<p class="computer-mcp__unknown">{t("settings.computers.mcp.unknown")}</p>}
          >
            {(list) => (
              <Show
                when={list().length > 0}
                fallback={
                  <Show when={!computer().mcp_error}>
                    <p class="computer-mcp__empty">{t("settings.computers.mcp.empty")}</p>
                  </Show>
                }
              >
                <ul class="computer-mcp__list">
                  <For each={list()}>
                    {(server) => (
                      <li class="computer-mcp__row">
                        <span class="computer-mcp__name">{server.name}</span>
                        <span class={`computer-mcp__state is-${server.state}`}>
                          {t(mcpStateKey(server.state))}
                        </span>
                        <span class="computer-mcp__tools">
                          {server.tool_count == null
                            ? t("settings.computers.mcp.toolsUnknown")
                            : t(
                                server.tool_count === 1
                                  ? "settings.computers.mcp.tools.one"
                                  : "settings.computers.mcp.tools.other",
                                { count: server.tool_count },
                              )}
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
            )}
          </Show>
        </section>
      </Show>
    );
  }

  return (
    <>
      {renderMcpServers()}
      {renderFacts()}
    </>
  );
}
