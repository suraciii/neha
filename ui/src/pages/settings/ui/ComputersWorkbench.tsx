// One Computers destination for Personal and Space Computers. A Space Admin
// whose Space has Hosted Computers keeps the two lists apart with a scope
// switch; every other reader sees the Personal list alone.
import { createEffect, createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import {
  type ComputerDetailRequest,
  computerAddRequest,
  computerDetailRequest,
} from "../model/route";
import type { AdminComputer, SettingsReadStatus } from "../model/store";
import type { SettingsSectionHead } from "./SettingsDialog";
import ComputersSection from "./settings/ComputersSection";
import type { ComputersSectionProps } from "./settings/computers/types";
import SpaceComputersSection from "./settings/SpaceComputersSection";
import type { createSpaceComputersSectionState } from "./settings/sectionState";

type SpaceComputersState = ReturnType<typeof createSpaceComputersSectionState>;
type Scope = "personal" | "space";

export interface ComputersWorkbenchProps extends ComputersSectionProps {
  /** Whether this reader administers the Space. */
  administers: boolean;
  /** Whether the Space has Hosted Computers worth switching to. */
  hasSpaceComputers: boolean;
  /** The head ComputersSection declared, so a subpage hides the scope switch. */
  computersHead?: SettingsSectionHead | null;
  /** A direct link to Space Computers opens this workbench on the Space scope. */
  initialScope?: Scope;
  /** The Space Computers pane's own state and reads. */
  spaceComputersState: SpaceComputersState;
  adminComputers: AdminComputer[];
  adminComputersStatus: SettingsReadStatus;
  onRefreshAdminComputers: () => Promise<void>;
  onSetDesktopQuotas: (perUser: number, perSpace: number) => Promise<boolean>;
  onStopAdminComputer: (computer: string) => Promise<boolean>;
}

export default function ComputersWorkbench(props: ComputersWorkbenchProps) {
  const [chosenScope, setChosenScope] = createSignal<Scope | null>(null);
  const canSwitch = () => !props.soloLocal && props.administers && props.hasSpaceComputers;
  const shownScope = (): Scope =>
    canSwitch() ? (chosenScope() ?? props.initialScope ?? "personal") : "personal";
  // A detail, add, or edit page owns the pane with its own head; the scope
  // switch belongs to the lists alone so no control floats above a subpage.
  const onListPage = () => (props.computersHead?.subpageDepth ?? 0) === 0;

  // Changing scope is changing page: a confirmation armed on either list
  // belongs to the page that asked for it, not to the page the reader moves
  // to. Drafts stay where they were; only the armed controls are released.
  function disarmScopes(): void {
    props.state.setArmedReset(null);
    props.state.setArmedDesktopDelete(null);
    props.state.setArmedDesktopStop(null);
    props.state.setArmedComputerRevoke(null);
    props.state.setArmedBotGrantRevoke(null);
    props.state.setArmedSshDelete(null);
    props.spaceComputersState.setArmedAdminStop(null);
  }
  const chooseScope = (next: Scope) => {
    if (next !== shownScope()) disarmScopes();
    setChosenScope(next);
  };

  // Leaving the page forgets the chosen scope again, so a later visit starts on
  // the addressed scope (Personal unless a direct link asked for Space).
  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) setChosenScope(null);
    },
  );

  // Another surface asked for the Personal add flow or one Personal Computer's
  // page: return to the Personal scope first so the section consumes the
  // request and opens the page it names. The first tracked run records the
  // requests already seen, so mounting the workbench never switches scope.
  let seenRequests: { add: number; detail: ComputerDetailRequest | null } | undefined;
  createEffect(
    () => {
      const shown = props.shown;
      const scope = shown ? shownScope() : null;
      const add = computerAddRequest();
      const detail = computerDetailRequest();
      if (!shown) return null;
      const previous = seenRequests;
      seenRequests = { add, detail };
      if (previous === undefined) return null;
      const addPending = add !== 0 && add !== previous.add;
      const detailPending = detail !== null && detail !== previous.detail;
      return addPending || detailPending ? scope : null;
    },
    (scope) => {
      if (scope === null || scope === "personal") return;
      disarmScopes();
      setChosenScope("personal");
    },
  );

  // Opening the Computers page reads the Admin inventory once through the
  // settings model, which also tells the Personal list whether a Space scope
  // exists. Every later switch into the Space scope asks for a fresh answer so
  // the quotas and running Hosted Computers are current.
  createEffect(
    () => (props.shown && canSwitch() ? shownScope() : null),
    (scope, prior) => {
      if (scope === "space" && prior === "personal") void props.onRefreshAdminComputers();
    },
  );

  return (
    <div class="settings-section settings-workbench settings-computers-workbench">
      <Show when={props.shown && canSwitch() && onListPage()}>
        <SegmentedControl<Scope>
          class="settings-workbench__scope"
          label={t("settings.computers.workbench.scope")}
          value={shownScope()}
          onChange={chooseScope}
          items={[
            { value: "personal", label: t("settings.computers.workbench.personal") },
            { value: "space", label: t("settings.computers.workbench.space") },
          ]}
        />
      </Show>
      <ComputersSection
        state={props.state}
        shown={props.shown && shownScope() === "personal"}
        soloLocal={props.soloLocal}
        localAppControlEnabled={props.localAppControlEnabled}
        account={props.account}
        mobile={props.mobile}
        onHead={props.onHead}
        spaceName={props.spaceName}
        externalOrigin={props.externalOrigin}
        deployment={props.deployment}
        computers={props.computers}
        bots={props.bots}
        computersCapability={props.computersCapability}
        isLocalDeployment={props.isLocalDeployment}
        publicHostsOnly={props.publicHostsOnly}
        status={props.status}
        onRefresh={props.onRefresh}
        busy={props.busy}
        onCreate={props.onCreate}
        onRename={props.onRename}
        onOpenDesktop={props.onOpenDesktop}
        onWake={props.onWake}
        onStop={props.onStop}
        onDelete={props.onDelete}
        onShare={props.onShare}
        onReset={props.onReset}
        onSetExecutionPolicy={props.onSetExecutionPolicy}
        onSetAppForegroundPolicy={props.onSetAppForegroundPolicy}
        onRevokeAppGrant={props.onRevokeAppGrant}
        onSetComputerUpdatePolicy={props.onSetComputerUpdatePolicy}
        onApplyComputerUpdate={props.onApplyComputerUpdate}
        onReadComputer={props.onReadComputer}
        onSetWorkspace={props.onSetWorkspace}
        onSetBackgroundLimit={props.onSetBackgroundLimit}
        commands={props.commands}
        onGetMcpConfig={props.onGetMcpConfig}
        onSetMcpConfig={props.onSetMcpConfig}
        onSetScreenGeometry={props.onSetScreenGeometry}
        onRequestPermission={props.onRequestPermission}
        onRunningProcesses={props.onRunningProcesses}
        onWatchProcessChanges={props.onWatchProcessChanges}
        onAdd={props.onAdd}
        onRevoke={props.onRevoke}
        onGrantBot={props.onGrantBot}
        onRevokeBotGrant={props.onRevokeBotGrant}
        onProbeSsh={props.onProbeSsh}
        onCreateSsh={props.onCreateSsh}
        onUpdateSsh={props.onUpdateSsh}
        onCreatePairToken={props.onCreatePairToken}
        onStartSshUpgrade={props.onStartSshUpgrade}
        onSshUpgradeStatus={props.onSshUpgradeStatus}
        onNote={props.onNote}
      />
      <Show when={props.shown && shownScope() === "space"}>
        <SpaceComputersSection
          state={props.spaceComputersState}
          capability={props.computersCapability}
          isLocalDeployment={props.isLocalDeployment}
          adminComputers={props.adminComputers}
          status={props.adminComputersStatus}
          onRefresh={props.onRefreshAdminComputers}
          busy={props.busy}
          onSetDesktopQuotas={props.onSetDesktopQuotas}
          onStopAdminComputer={props.onStopAdminComputer}
          onNote={props.onNote}
        />
      </Show>
    </div>
  );
}
