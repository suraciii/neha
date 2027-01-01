// The props and section-state contract for the Computers settings pane.
import type { Accessor, Setter } from "solid-js";
import type {
  Account,
  Bot,
  Commands,
  Computer,
  ComputerMcpConfigResult,
  ComputerMcpServerConfig,
  ComputerMcpTestResult,
  ComputerPairToken,
  ComputerSshCreate,
  ComputerSshProbe,
  ComputerSshUpdate,
  ComputerUpdatePolicy,
  DeploymentConfig,
  LocalExecutionPolicy,
  ScreenGeometry,
  SshProbeResult,
  SshUpgradeJob,
} from "@/shared/api";
import type { WriteOutcome } from "@/shared/lib/errors";
import type { DesktopCapability, SettingsReadStatus } from "../../../model/store";
import type { SettingsSectionHead } from "../../SettingsDialog";
import type { SectionProps } from "../SectionProps";
import type { createComputersSectionState } from "../sectionState";
import type { createComputersModel } from "./model";
import type { ThisComputer } from "./pairing";
import type { AddStage } from "./presentation";

export type ComputersSectionState = ReturnType<typeof createComputersSectionState>;

// Transient edit drafts and feedback owned by the section, keyed by Computer
// id. Keeping them here lets a list refresh that returns a new object for the
// same Computer preserve what the reader was editing.
export interface WorkspaceDraft {
  computer: string;
  value: string;
}

export interface PolicyDraft {
  computer: string;
  policy: LocalExecutionPolicy;
}

export interface ScreenGeometryDraft {
  computer: string;
  geometry: ScreenGeometry;
}

export interface WorkspaceDetailState {
  workspaceDraft: Accessor<WorkspaceDraft | null>;
  setWorkspaceDraft: Setter<WorkspaceDraft | null>;
  workspaceError: Accessor<string | null>;
  setWorkspaceError: Setter<string | null>;
  workspaceSaving: Accessor<boolean>;
  setWorkspaceSaving: Setter<boolean>;
  workspaceOpening: Accessor<boolean>;
  setWorkspaceOpening: Setter<boolean>;
  workspaceOpenError: Accessor<string | null>;
  setWorkspaceOpenError: Setter<string | null>;
}

export interface PermissionDetailState {
  permissionBusy: Accessor<string | null>;
  setPermissionBusy: Setter<string | null>;
  permissionFeedback: Accessor<string | null>;
  setPermissionFeedback: Setter<string | null>;
}

export interface RuntimeDetailState {
  policyDraft: Accessor<PolicyDraft | null>;
  setPolicyDraft: Setter<PolicyDraft | null>;
  /** Why the Space refused the last execution-policy write, kept on the row. */
  policyError: Accessor<string | null>;
  setPolicyError: Setter<string | null>;
  screenGeometryDraft: Accessor<ScreenGeometryDraft | null>;
  setScreenGeometryDraft: Setter<ScreenGeometryDraft | null>;
}

export interface ComputersDetailState {
  workspace: WorkspaceDetailState;
  permission: PermissionDetailState;
  runtime: RuntimeDetailState;
}

export interface ComputersSectionProps extends SectionProps {
  state: ComputersSectionState;
  /** A personal Local Space names its own machine simply Computers. */
  soloLocal?: boolean;
  /** Whether the user opted into the `local_app_control` experimental feature. */
  localAppControlEnabled?: boolean;
  /** A narrow viewport draws the page head in the dialog, not in the pane. */
  mobile?: boolean;
  /** A section page that is not its list names the phone's head. */
  onHead?: (head: SettingsSectionHead | null) => void;
  /** The name of the Space this page shows, when the Space has one. */
  spaceName?: string | null;
  /** The Local Space's advertised HTTPS address, even on a loopback page. */
  externalOrigin?: string;
  /** The Deployment this page resolved, which names the installers the add and
   * pair pages link to. Absent keeps the releases page an older server left. */
  deployment?: DeploymentConfig | null;
  computers: Computer[];
  bots: Bot[];
  /** The signed-in Account, which owns the Local Computers it paired. */
  account: Account;
  computersCapability: DesktopCapability;
  /** A Local Deployment hides the priced Hosted Compute surfaces. */
  isLocalDeployment?: boolean;
  /** The Space's effective policy reaches only public SSH endpoints. */
  publicHostsOnly?: boolean;
  status: SettingsReadStatus;
  onRefresh: () => Promise<void>;
  busy: boolean;
  onCreate: (input: { name: string; sharing: Computer["sharing"] }) => Promise<boolean>;
  onRename: (computer: string, name: string) => Promise<boolean>;
  onOpenDesktop: (bot: string) => void;
  onWake: (computer: string) => Promise<boolean>;
  onStop: (computer: string) => Promise<boolean>;
  onDelete: (computer: string) => Promise<boolean>;
  // Defaults to `shared`; an explicit `exclusive` takes a shared Computer back
  // to one Bot only, which `computer_update` allows when at most one Bot uses it.
  onShare: (computer: string, sharing?: Computer["sharing"]) => Promise<boolean>;
  onReset: (computer: string) => Promise<boolean>;
  /** Writes a Local Computer's execution policy for every Bot of its owner. */
  onSetExecutionPolicy: (computer: Computer, policy: LocalExecutionPolicy) => Promise<boolean>;
  /** Writes whether app actions must ask before taking window focus. */
  onSetAppForegroundPolicy?: (
    computer: Computer,
    requireForegroundConsent: boolean,
  ) => Promise<boolean>;
  /** Withdraws one owner-approved app grant from a Local Computer. */
  onRevokeAppGrant?: (computer: Computer, appId: string) => Promise<boolean>;
  /** Writes a Local Computer's owner-only update policy; the Space refuses anyone else. */
  onSetComputerUpdatePolicy: (computer: Computer, policy: ComputerUpdatePolicy) => Promise<boolean>;
  /**
   * Starts a Local Computer's one-click update. The Space answers once the
   * update is on its way with the Computer as it now reads; a refusal answers
   * null and the dialog shows the Space's reason.
   */
  onApplyComputerUpdate: (computer: string) => Promise<Computer | null>;
  /**
   * Reads one Computer as the Space now reads it, for a page that follows an
   * update, and puts the view in the shared list at once; null once the
   * Computer is gone.
   */
  onReadComputer: (computer: string) => Promise<Computer | null>;
  /** Writes a Local Computer's working directory for its Bots. */
  onSetWorkspace: (computer: Computer, workspace: string) => Promise<WriteOutcome>;
  onSetBackgroundLimit: (computer: Computer, limit: number) => Promise<WriteOutcome>;
  commands?: Commands;
  /** Reads a Computer's complete owner-only local MCP server table. */
  onGetMcpConfig: (computer: Computer) => Promise<ComputerMcpConfigResult>;
  /** Replaces a Computer's local MCP server table and hot-reloads it. */
  onSetMcpConfig: (
    computer: Computer,
    servers: ComputerMcpServerConfig[],
  ) => Promise<ComputerMcpConfigResult>;
  /** Tests one configured Computer-local MCP server live over the daemon channel. */
  onTestMcp?: (computer: Computer, server: string) => Promise<ComputerMcpTestResult>;
  /** Writes the resolution every Bot desktop on a Hosted Computer runs at. */
  onSetScreenGeometry: (computer: Computer, geometry: ScreenGeometry) => Promise<boolean>;
  /** Requests the native permission guide or settings pane on a Local Computer. */
  onRequestPermission?: (
    computer: Computer,
    permission: string,
    openSettings: boolean,
  ) => Promise<string>;
  /** How many background processes one Computer is running right now. */
  onRunningProcesses: (computer: string) => Promise<number | null>;
  /** Follows the live process wakes while a stop or reset confirmation waits. */
  onWatchProcessChanges: (listener: (computer: string) => void) => () => void;
  /** Pairs a one-use code and answers the new Computer's id, or null. */
  onAdd: (code: string) => Promise<string | null>;
  onRevoke: (computer: string) => Promise<boolean>;
  onGrantBot: (computer: string, bot: string) => Promise<boolean>;
  onRevokeBotGrant: (computer: string, bot: string) => Promise<boolean>;
  /** Reads an SSH host key, then tests the credential the User names. */
  onProbeSsh: (input: ComputerSshProbe) => Promise<SshProbeResult | null>;
  onCreateSsh: (input: ComputerSshCreate) => Promise<boolean>;
  onUpdateSsh: (input: ComputerSshUpdate) => Promise<boolean>;
  /** Mints a one-time pairing token for another computer, or null on refusal. */
  onCreatePairToken: () => Promise<ComputerPairToken | null>;
  /** Starts an SSH Computer's upgrade after confirmation; answers the job id. */
  onStartSshUpgrade: (computer: string, releaseBase?: string) => Promise<string | null>;
  /** Reads one SSH upgrade job's progress; null when it cannot be read. */
  onSshUpgradeStatus: (computer: string, job: string) => Promise<SshUpgradeJob | null>;
}

// What the extracted Computer views share: the section's props and state, the
// derived model and pairing state, and the page navigation, focus, and ref
// registrations the section shell owns. Views keep their own drafts and pickers
// so the shell stays a small composition root.
export interface ComputersViewContext {
  props: ComputersSectionProps;
  state: ComputersSectionState;
  model: ReturnType<typeof createComputersModel>;
  pairing: ThisComputer;
  savingRename: Accessor<boolean>;
  setSavingRename: Setter<boolean>;
  setSshBusy: Setter<boolean>;
  setAddTrigger: (element: HTMLButtonElement | undefined) => void;
  setAddBack: (element: HTMLButtonElement | undefined) => void;
  setAddBody: (element: HTMLDivElement | undefined) => void;
  setDetailName: (element: HTMLHeadingElement | undefined) => void;
  addTrigger: () => HTMLButtonElement | undefined;
  menuTriggers: Map<string, HTMLButtonElement>;
  rowButtons: Map<string, HTMLButtonElement>;
  optionTriggers: Map<AddStage, HTMLButtonElement>;
  openAdd: () => void;
  openDetail: (computer: Computer) => void;
  closeDetail: () => void;
  leaveAdd: () => void;
  revealComputer: (id: string) => boolean;
  setPendingDetail: Setter<string | null>;
  chooseAddStage: (stage: AddStage) => void;
  backFromAdd: () => void;
  closeSshStage: () => void;
  editSsh: (computer: Computer) => void;
  addStageTitle: () => string;
  focusDialogClose: () => void;
  focusMenuTrigger: (computer: string) => void;
  armDesktopStop: (computer: string) => void;
  armReset: (computer: string) => void;
}
