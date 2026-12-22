// One Computer's details at the foot of its page: the facts the page does not
// already show, and its Computer MCP servers. A machine with no reported MCP
// servers stays quiet until its owner opens Advanced; a configured machine or
// one with a refused configuration shows the section on the first screen.
import { createSignal, Show } from "solid-js";
import type { Computer, ComputerMcpConfigResult, ComputerMcpServerConfig } from "@/shared/api";
import { t } from "@/shared/i18n";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import ComputerMcpSection from "./ComputerMcpSection";
import { sshAccess, workspaceOf } from "./presentation";

interface ComputerInfoSectionProps {
  computer: Computer;
  accountId?: string;
  busy?: boolean;
  /** Whether this Space runs worker-backed Hosted Computers with a daemon. */
  computeSupported?: boolean;
  onGetMcpConfig?: (computer: Computer) => Promise<ComputerMcpConfigResult>;
  onSetMcpConfig?: (
    computer: Computer,
    servers: ComputerMcpServerConfig[],
  ) => Promise<ComputerMcpConfigResult>;
}

export default function ComputerInfoSection(props: ComputerInfoSectionProps) {
  // Read the parent's Computer through an accessor so the detail follows a
  // refreshed record instead of pinning the first object it was rendered with.
  const computer = () => props.computer;
  // The closed Advanced fold mounts nothing, so an unconfigured machine keeps
  // no MCP section in the page until its owner asks for it.
  const [advancedOpen, setAdvancedOpen] = createSignal(false);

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

  const ssh = () => computer().kind === "ssh";
  // A configuration error or any reported server earns the first screen. An
  // empty or unreported list is not a User's everyday concern: its section
  // waits folded behind Advanced so the page stays calm and a first-time owner
  // can still find it.
  const missingMcp = () => (computer().missing_capabilities ?? []).includes("computer_mcp");
  const hasMcpServers = () => {
    const current = computer();
    return missingMcp() || Boolean(current.mcp_error) || (current.mcp_servers?.length ?? 0) > 0;
  };

  function renderMcpServers() {
    return (
      <ComputerMcpSection
        computer={computer}
        accountId={props.accountId}
        busy={props.busy}
        computeSupported={props.computeSupported}
        onGetMcpConfig={props.onGetMcpConfig}
        onSetMcpConfig={props.onSetMcpConfig}
      />
    );
  }

  return (
    <>
      <Show when={!ssh() && hasMcpServers()}>{renderMcpServers()}</Show>
      {renderFacts()}
      <Show when={!ssh() && !hasMcpServers()}>
        <Disclosure
          class="computer-device__details computer-advanced"
          title={t("settings.computers.advanced")}
          open={advancedOpen()}
          onToggle={setAdvancedOpen}
        >
          <Show when={advancedOpen()}>{renderMcpServers()}</Show>
        </Disclosure>
      </Show>
    </>
  );
}
