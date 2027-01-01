// The one Advanced fold at the foot of a Computer's page, plus the MCP table
// when that table has something a reader must not have to hunt for. Whether
// the fold has content and whether the MCP table moves to the first screen are
// separate decisions: a configured or refused MCP table leaves the fold in
// place for the working directory, while an empty one stays folded.

import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, Show } from "solid-js";
import type {
  Computer,
  ComputerMcpConfigResult,
  ComputerMcpServerConfig,
  ComputerMcpTestResult,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import type { WriteOutcome } from "@/shared/lib/errors";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import { computerMcpDraftRequest } from "../../../model/route";
import ComputerBackgroundLimitSection from "./ComputerBackgroundLimitSection";
import ComputerMcpSection from "./ComputerMcpSection";
import { mcpOnFirstScreen, sshAccess, workspaceOf } from "./presentation";

interface ComputerInfoSectionProps {
  computer: Computer;
  accountId?: string;
  busy?: boolean;
  /** Whether this Space runs worker-backed Hosted Computers with a daemon. */
  computeSupported?: boolean;
  /** Whether the local owner's working-directory block belongs in the fold. */
  hasWorkspace?: boolean;
  /** The working-directory block; it mounts only while the fold is open. */
  workspace?: JSX.Element;
  onGetMcpConfig?: (computer: Computer) => Promise<ComputerMcpConfigResult>;
  onSetMcpConfig?: (
    computer: Computer,
    servers: ComputerMcpServerConfig[],
  ) => Promise<ComputerMcpConfigResult>;
  onTestMcp?: (computer: Computer, server: string) => Promise<ComputerMcpTestResult>;
  onSetBackgroundLimit?: (computer: Computer, limit: number) => Promise<WriteOutcome>;
}

export default function ComputerInfoSection(props: ComputerInfoSectionProps) {
  // Read the parent's Computer through an accessor so the detail follows a
  // refreshed record instead of pinning the first object it was rendered with.
  const computer = () => props.computer;
  const [open, setOpen] = createSignal(false);
  // An MCP editor must not jump between the fold and the first screen while
  // the reader is typing. Promotion is held until that editor closes; an
  // already-promoted table stays promoted.
  const [mcpEditing, setMcpEditing] = createSignal(false);
  // Hold the saved notice and focus handback across a fold -> first-screen
  // promotion when the first server is added from inside Advanced.
  const [promotedNotice, setPromotedNotice] = createSignal<{
    status: string;
    focusAdd: boolean;
  } | null>(null);
  // A table that earned the first screen keeps it. The rendered state is
  // derived so a configured table shows at once, while a table that starts
  // reporting during an edit waits for that editor to close.
  const firstScreen = createMemo(() => mcpOnFirstScreen(computer()));
  const [earned, setEarned] = createSignal(false);
  createEffect(
    () => ({ first: firstScreen(), editing: mcpEditing() }),
    ({ first, editing }) => {
      if (first && !editing) setEarned(true);
    },
  );
  const promoted = () => earned() || (!mcpEditing() && firstScreen());

  // When another surface (such as Plugins → Manual add) hands off a local MCP
  // draft for this Computer, open the Advanced fold automatically so the MCP
  // editor mounts and receives it.
  createEffect(
    () => {
      const request = computerMcpDraftRequest();
      return request !== null && request.computer === computer().id ? request.request : null;
    },
    (requestId) => {
      if (requestId !== null) setOpen(true);
    },
  );

  const ssh = () => computer().kind === "ssh";
  const owner = () => props.accountId === undefined || computer().owner === props.accountId;
  // Only a Local Computer or a worker-backed Hosted Computer has a daemon
  // channel for editing MCP. A process-local Hosted Computer keeps a promoted
  // read-only list if it reported servers, without showing an empty Advanced
  // fold that invites editing it cannot support.
  const hasDaemon = () =>
    computer().kind === "local" ||
    (computer().kind === "hosted" && props.computeSupported === true);
  // A reported or refused MCP table is readable by anyone who can read the
  // Computer; only its owner may add one while the table is still empty. SSH
  // Computers run no local daemon, so they never carry one.
  const mcpInside = () => hasDaemon() && owner() && !promoted();
  const backgroundLimitInside = () => computer().kind === "local" && owner();
  const factsVisible = () =>
    ssh() || (computer().kind !== "local" && computer().working_dir.trim() !== "");
  const hasAdvanced = () =>
    props.hasWorkspace === true || backgroundLimitInside() || factsVisible() || mcpInside();

  return (
    <>
      <Show when={promoted() && !ssh()}>{renderMcp(true)}</Show>
      <Show when={hasAdvanced()}>
        <Disclosure
          class="computer-fold computer-advanced"
          open={open()}
          onToggle={setOpen}
          summary={
            <>
              <span class="computer-fold__icon">
                <Icon name="wrench" size="sm" />
              </span>
              <span class="computer-fold__label">{t("settings.computers.advanced")}</span>
            </>
          }
        >
          <Show when={open()}>
            <div class="computer-advanced__body">
              <Show when={props.hasWorkspace === true}>{props.workspace}</Show>
              <Show when={backgroundLimitInside()}>
                <ComputerBackgroundLimitSection
                  computer={computer()}
                  accountId={props.accountId}
                  busy={props.busy}
                  onSetBackgroundLimit={props.onSetBackgroundLimit}
                />
              </Show>
              <Show when={factsVisible()}>{renderFacts()}</Show>
              <Show when={mcpInside()}>{renderMcp(false)}</Show>
            </div>
          </Show>
        </Disclosure>
      </Show>
    </>
  );

  function renderMcp(isPromoted: boolean) {
    return (
      <ComputerMcpSection
        computer={computer}
        accountId={props.accountId}
        busy={props.busy}
        computeSupported={props.computeSupported}
        initialStatus={isPromoted ? () => promotedNotice()?.status ?? null : undefined}
        focusAddOnMount={isPromoted ? () => promotedNotice()?.focusAdd === true : undefined}
        onSavedNotice={
          isPromoted
            ? undefined
            : (message) => setPromotedNotice({ status: message, focusAdd: true })
        }
        onNoticeConsumed={isPromoted ? () => setPromotedNotice(null) : undefined}
        onGetMcpConfig={props.onGetMcpConfig}
        onSetMcpConfig={props.onSetMcpConfig}
        onTestMcp={props.onTestMcp}
        onEditingChange={(editing) => setMcpEditing(editing)}
      />
    );
  }

  // A Hosted or SSH Computer's remote directory and the SSH account's
  // read-write state are facts, never an edit: only a Local Computer's owner
  // changes a working directory.
  function renderFacts() {
    return (
      <div class="computer-device__facts computer-advanced__row">
        <Show when={computer().kind !== "local" && computer().working_dir.trim() !== ""}>
          <DetailRow label={t("bot.computer.workspace")}>
            <span class="mono">{workspaceOf(computer())}</span>
          </DetailRow>
        </Show>
        <Show when={ssh()}>
          <DetailRow label={t("computer.appControl.access")}>{sshAccess(computer())}</DetailRow>
        </Show>
      </div>
    );
  }
}
