import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, For, onSettled, Show, untrack } from "solid-js";
import { AccountSection } from "@/shared/account";
import type {
  Account,
  ApprovalExceptionView,
  ApprovalMode,
  AuthenticatorSetup,
  BoardView,
  Bot,
  CatalogModelMatch,
  CatalogStatus,
  CatalogVendor,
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
  CreatedSpaceInvitation,
  DepartureImpact,
  DeploymentConfig,
  EffectiveReviewModel,
  Group,
  HostMe,
  InFlightMode,
  LabFlagView,
  LocalExecutionPolicy,
  MemberQuotaMode,
  Model,
  ModelOverrideField,
  ModelOverrides,
  NotificationScope,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
  QuotaStatusResult,
  Rule,
  ScreenGeometry,
  Session,
  SpaceInvitation,
  SpaceLimitsView,
  SpaceMember,
  SpaceQuotaGetResult,
  SshProbeResult,
  SshUpgradeJob,
  ThinkingLevel,
  UsagePeriod,
  UsageSummaryResult,
  User,
} from "@/shared/api";
import { computerComputeSupported, consoleUrl, isLocalDeployment, isSoloLocal } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { WriteOutcome } from "@/shared/lib/errors";
import { type LabCopyEntry, hasLabsSection as labsSectionVisible } from "@/shared/lib/flags";
import { closeShortcutLayer, openShortcutLayer } from "@/shared/lib/interaction";
import { isVoiceOnlyModel, modelProviderSource } from "@/shared/lib/models";
import type { UsageKind } from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import DialogShell from "@/shared/ui/DialogShell";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import PageHeader from "@/shared/ui/PageHeader";
import type {
  CustomProviderInput,
  ProviderConnectInput,
  ProviderPreviewInput,
} from "@/widgets/provider-connect";
import {
  canonicalSettingsSection,
  consumePreferencesAnchor,
  effectiveSettingsSection,
  type PreferencesAnchorRequest,
  type PreferencesFocusAnchor,
  preferencesAnchorRequest,
  SETTINGS_NAV_GOVERNANCE,
  SETTINGS_NAV_MAIN,
  type SettingsSection,
} from "../model/route";
import type {
  AdminComputer,
  DesktopCapability,
  SessionsStatus,
  SettingsReadStatus,
  SpaceLimitsPatch,
  SpaceLimitsSaveResult,
} from "../model/store";
import {
  newSettingsSubpageSession,
  pushSettingsSubpage,
  recordedSettingsSubpage,
} from "../model/subpageHistory";
import ComputersWorkbench from "./ComputersWorkbench";
import ModelConfigDialog from "./ModelConfigDialog";
import ModelWorkbench, { personalModelsAvailable } from "./ModelWorkbench";
import ApprovalsSection from "./settings/ApprovalsSection";
import ChannelsSection from "./settings/ChannelsSection";
import {
  type CompanionSettingsController,
  createCompanionSettingsController,
} from "./settings/companionSettings";
import type { DevicePushSettingController } from "./settings/DevicePushSetting";
import type { LabsFlagsStatus } from "./settings/LabsGroup";
import LabsSection from "./settings/LabsSection";
import MembersSection from "./settings/MembersSection";
import PreferencesSection from "./settings/PreferencesSection";
import type { SectionNote } from "./settings/SectionProps";
import { createSettingsSectionState, disarmSettingsConfirmations } from "./settings/sectionState";
import type { UsageModelPriceTarget } from "./settings/usagePrice";
import {
  createLegacySettingsPorts,
  SettingsPortsProvider,
  useSettingsPorts,
} from "./settingsContext";
import UsageWorkbench from "./UsageWorkbench";
import "./SettingsDialog.css";

// The glyph each section's row shows.
const SECTION_ICON: Record<SettingsSection, IconName> = {
  preferences: "contrast",
  approvals: "shield",
  usage: "chart",
  models: "cpu",
  "personal-models": "key",
  "space-usage": "chart",
  computers: "monitor",
  "space-computers": "monitor",
  plugins: "extension",
  automations: "routine",
  labs: "sparkles",
  "space-labs": "sparkles",
  vault: "lock",
  members: "users",
  notifications: "bell",
  channels: "message",
  account: "key",
};

export interface SettingsDialogState {
  deployment: DeploymentConfig | null;
  /** From SettingsPage's Account accessor. */
  account: Account;
  /** A shell request to open the Account pane's Connect phone dialog. */
  autoOpenPhoneConnect?: boolean;
  /** From SettingsPage's shell Providers. */
  providers: Provider[];
  /** From SettingsPage's shell Models. */
  models: Model[];
  /** From SettingsPage's shared Chat Computers. */
  computers: Computer[];
  /** From SettingsPage's shared Chat Bots. */
  bots: Bot[];
  /** From SettingsState.vendors. */
  vendors: CatalogVendor[];
  /** From SettingsState.catalog. */
  catalog: CatalogStatus | null;
  /** From SettingsState.users. */
  users: User[];
  members: SpaceMember[];
  // Member count already known from the workspace roster before the People
  // section finishes its own read, so multi-member nav sections never pop in.
  knownMemberCount?: number;
  /** From SettingsState.invitations. */
  invitations: SpaceInvitation[];
  /** From SettingsState.spaceSettingsLoaded. */
  spaceSettingsLoaded: boolean;
  /** From SettingsState.allowPersonalProviders. */
  allowPersonalProviders?: boolean;
  /** From SettingsState.defaultThinking. */
  defaultThinking?: ThinkingLevel | null;
  /** From SettingsState.spaceLimits. */
  spaceLimits: SpaceLimitsView | null;
  /** From SettingsState.lastProviderDefault. */
  lastProviderDefault?: string | null;
  lastProviderId?: string | null;
  /** Usage and quota slices. */
  usagePeriod?: UsagePeriod;
  /** From SettingsState.myUsageKind. */
  myUsageKind?: UsageKind;
  myUsage?: UsageSummaryResult | null;
  myUsageStatus?: SettingsReadStatus;
  spaceUsagePeriod?: UsagePeriod;
  spaceUsage?: UsageSummaryResult | null;
  spaceUsageStatus?: SettingsReadStatus;
  spaceQuota?: SpaceQuotaGetResult | null;
  spaceQuotaStatus?: SettingsReadStatus;
  quotaStatus?: QuotaStatusResult | null;
  /** From SettingsState.computersCapability. */
  computersCapability: DesktopCapability;
  /** From SettingsState.adminComputers. */
  adminComputers: AdminComputer[];
  /** From SettingsState.computersStatus. */
  computersStatus: SettingsReadStatus;
  /** From SettingsState.adminComputersStatus. */
  adminComputersStatus: SettingsReadStatus;
  /** From SettingsState.catalogLoadStatus. */
  catalogLoadStatus: SettingsReadStatus;
  /** From SettingsState.usersStatus. */
  usersStatus: SettingsReadStatus;
  /** From SettingsState.providersStatus. */
  providersStatus: SettingsReadStatus;
  /** From SettingsState.policiesStatus. */
  policiesStatus: SettingsReadStatus;
  /** From SettingsState.invitationsStatus. */
  invitationsStatus: SettingsReadStatus;
  /** From SettingsState.sessions. */
  sessions: Session[];
  /** From SettingsState.sessionsStatus. */
  sessionsStatus: SessionsStatus;
  /** From SettingsPage's shell-owned whole-Space mute. */
  spaceMuted: boolean;
  /** From SettingsState.inFlightMode. */
  inFlightMode: InFlightMode;
  /** From SettingsState.approvalMode. */
  approvalMode: ApprovalMode;
  /** From SettingsState.autoReviewAvailable. */
  autoReviewAvailable: boolean | null;
  /** From SettingsState.reviewModelConfigured. */
  reviewModelConfigured: string | null;
  /** From SettingsState.reviewModelEffective. */
  reviewModelEffective: EffectiveReviewModel | null;
  /** From SettingsState.approvalExceptions. */
  approvalExceptions: ApprovalExceptionView[];
  /** From SettingsState.rules. */
  rules: Rule[];
  /** From SettingsState.rulesStatus. */
  rulesStatus: SettingsReadStatus;
  /** Evaluated experimental feature toggles for this Space and User. */
  labs?: LabFlagView[];
  /** Whether the feature-flag snapshot is idle, ready, or failed. */
  flagsStatus?: LabsFlagsStatus;
  /** Optional copy map override for tests; defaults to production `LAB_COPY`. */
  labCopy?: Readonly<Record<string, LabCopyEntry>>;
  /** From SettingsState.managing. */
  busy: boolean;
  /** From SettingsState.manageError, localized by SettingsPage. */
  error: string | null;
}

/** A section can put its current subpage in the fixed Settings header. */
export interface SettingsSectionHead {
  title?: string;
  action?: JSX.Element;
  /**
   * The Back control returns to the page that owns this head, not to the
   * Settings directory, so its name says where it goes.
   */
  backLabel?: string;
  /** Replaces the head's Back; the Settings list is the default. */
  onBack?: () => void;
  /** Blocks Back while a subpage's write is pending. */
  backDisabled?: boolean;
  /**
   * How many phone pages above the Settings sections this page sits: 1 for a
   * detail or create page, 2 for a page opened from one of those.
   */
  subpageDepth?: 1 | 2;
  /**
   * Centre the title between its Back and action slots, the way a detail page
   * reads its subject. The directory and the other Settings sections keep
   * their left-aligned title.
   */
  centered?: boolean;
}

export interface SettingsDialogActions {
  /** From createSettings().refreshComputers. */
  onRefreshComputers: () => Promise<void>;
  /** From createSettings().refreshAdminComputers. */
  onRefreshAdminComputers: () => Promise<void>;
  /** From SettingsPage's wrapper around createSettings().refreshCatalogRead. */
  onRefreshCatalog: () => Promise<void>;
  /** From createSettings().refreshUsers. */
  onRefreshPeople: () => Promise<void>;
  /** From createSettings().refreshProviders. */
  onRefreshProviders: () => Promise<void>;
  /** From SettingsPage's wrapper around createSettings().refreshPolicies. */
  onRefreshPolicies: () => Promise<void>;
  /** From createSettings().refreshInvitations. */
  onRefreshInvitations: () => Promise<void>;
  /** From SettingsPage's shell-owned mute writer. */
  onSpaceMuted: (muted: boolean) => Promise<boolean>;
  /** From createSettings().setInFlightMode. */
  onInFlightMode: (mode: InFlightMode) => Promise<boolean>;
  /** From createSettings().setApprovalMode. */
  onApprovalMode: (mode: ApprovalMode) => Promise<boolean>;
  /** From createSettings().setReviewModel. */
  onReviewModel: (model: string | null) => Promise<boolean>;
  /** From createSettings().addException. */
  onAddException: (effect: "ask" | "allow", text: string) => Promise<boolean>;
  /** From createSettings().removeException. */
  onRemoveException: (id: string) => Promise<boolean>;
  /** From createSettings().toggleException. */
  onToggleException: (id: string, enabled: boolean) => Promise<boolean>;
  /** From createSettings().refreshRules. */
  onRefreshRules: () => Promise<void>;
  /** From createSettings().removeRules. */
  onRemoveRules: (rules: string[]) => Promise<boolean>;
  /** From createSettings().addRule. */
  onAddRule: (rule: {
    bot: string;
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
    computer?: string | null;
  }) => Promise<boolean>;
  /** From SettingsPage's shell route close callback. */
  onClose: () => void;
  /** From the route: keeps the account-menu focus wish for a close that walks history itself. */
  requestAccountFocus: () => void;
  /** From createSettings().createComputer. */
  onCreate: (input: { name: string; sharing: Computer["sharing"] }) => Promise<boolean>;
  /** From createSettings().renameComputer. */
  onRename: (computer: string, name: string) => Promise<boolean>;
  /** From createSettings().setDesktopQuotas. */
  onSetDesktopQuotas: (perUser: number, perSpace: number) => Promise<boolean>;
  /** From createSettings().setSpaceLimits. */
  onSetSpaceLimits: (patch: SpaceLimitsPatch) => Promise<SpaceLimitsSaveResult>;
  /** From createSettings().stopAdminComputer. */
  onStopAdminComputer: (computer: string) => Promise<boolean>;
  /** From SettingsPage's shell-owned Desktop opener. */
  onOpenDesktop: (bot: string) => void;
  /** From createSettings().wakeComputer. */
  onWake: (computer: string) => Promise<boolean>;
  /** From createSettings().stopComputer. */
  onStop: (computer: string) => Promise<boolean>;
  /** From createSettings().deleteComputer. */
  onDelete: (computer: string) => Promise<boolean>;
  /** From createSettings().shareComputer. */
  onShare: (computer: string, sharing?: Computer["sharing"]) => Promise<boolean>;
  /** From createSettings().resetComputer. */
  onReset: (computer: string) => Promise<boolean>;
  /** From createSettings().setComputerExecutionPolicy. */
  onSetExecutionPolicy: (computer: Computer, policy: LocalExecutionPolicy) => Promise<boolean>;
  /** From createSettings().setComputerAppForegroundPolicy; absent in older fixtures. */
  onSetAppForegroundPolicy?: (
    computer: Computer,
    requireForegroundConsent: boolean,
  ) => Promise<boolean>;
  /** From createSettings().revokeComputerAppGrant; absent in older fixtures. */
  onRevokeAppGrant?: (computer: Computer, appId: string) => Promise<boolean>;
  /** From createSettings().setComputerUpdatePolicy. */
  onSetComputerUpdatePolicy: (computer: Computer, policy: ComputerUpdatePolicy) => Promise<boolean>;
  /** From createSettings().applyComputerUpdate; null when the Space refused. */
  onApplyComputerUpdate: (computer: string) => Promise<Computer | null>;
  /** From createSettings().readComputer, for a page that follows an update. */
  onReadComputer: (computer: string) => Promise<Computer | null>;
  /** From createSettings().setComputerWorkspace. */
  onSetWorkspace: (computer: Computer, workspace: string) => Promise<WriteOutcome>;
  /** From createSettings().setComputerBackgroundLimit. */
  onSetBackgroundLimit: (computer: Computer, limit: number) => Promise<WriteOutcome>;
  /** From createSettings().getComputerMcpConfig. */
  onGetMcpConfig: (computer: Computer) => Promise<ComputerMcpConfigResult>;
  /** From createSettings().setComputerMcpConfig. */
  onSetMcpConfig: (
    computer: Computer,
    servers: ComputerMcpServerConfig[],
  ) => Promise<ComputerMcpConfigResult>;
  /** From createSettings().testComputerMcp; absent in older fixtures. */
  onTestMcp?: (computer: Computer, server: string) => Promise<ComputerMcpTestResult>;
  /** From createSettings().setComputerScreenGeometry. */
  onSetScreenGeometry: (computer: Computer, geometry: ScreenGeometry) => Promise<boolean>;
  /** From createSettings().requestComputerPermission; absent in older fixtures. */
  onRequestPermission?: (
    computer: Computer,
    permission: string,
    openSettings: boolean,
  ) => Promise<string>;
  /** How many background processes one Computer is running, for the stop and reset confirmations. */
  onRunningProcesses: (computer: string) => Promise<number | null>;
  /** Follows the live process wakes while a stop or reset confirmation waits. */
  onWatchProcessChanges: (listener: (computer: string) => void) => () => void;
  /** From createSettings().addComputer; answers the new Computer's id. */
  onAdd: (code: string) => Promise<string | null>;
  /** From createSettings().revokeComputer. */
  onRevoke: (computer: string) => Promise<boolean>;
  /** From createSettings().grantBot. */
  onGrantBot: (computer: string, bot: string) => Promise<boolean>;
  /** From createSettings().revokeBotGrant. */
  onRevokeBotGrant: (computer: string, bot: string) => Promise<boolean>;
  /** From createSettings().probeSshComputer; a refused probe answers null. */
  onProbeSsh: (input: ComputerSshProbe) => Promise<SshProbeResult | null>;
  /** From createSettings().createSshComputer. */
  onCreateSsh: (input: ComputerSshCreate) => Promise<boolean>;
  /** From createSettings().updateSshComputer. */
  onUpdateSsh: (input: ComputerSshUpdate) => Promise<boolean>;
  /** From createSettings().createComputerPairToken; a refusal answers null. */
  onCreatePairToken: () => Promise<ComputerPairToken | null>;
  /** From createSettings().startSshUpgrade; answers the job the section polls. */
  onStartSshUpgrade: (computer: string, releaseBase?: string) => Promise<string | null>;
  /** From createSettings().readSshUpgrade; null when the job cannot be read. */
  onSshUpgradeStatus: (computer: string, job: string) => Promise<SshUpgradeJob | null>;
  /** From createSettings().connectVendor. */
  onConnect: (input: ProviderConnectInput) => Promise<boolean>;
  /** From createSettings().connectProvider. */
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  /** From createSettings().refreshProviderModels. */
  onRefresh: (provider: string) => Promise<"endpoint" | "metadata" | false>;
  /** From createSettings().testProvider. */
  onProviderTest: (provider: string) => Promise<ProviderTestResult>;
  /** From createSettings().testProviderDraft. */
  onProviderTestDraft: (input: {
    provider?: string;
    baseUrl?: string;
    apiKey?: string;
    protocol?: ProviderProtocol;
    model?: string;
  }) => Promise<ProviderTestResult>;
  /** From createSettings().editProvider. */
  onProviderEdit?: (
    provider: string,
    changes: {
      name?: string;
      enabled?: boolean;
      base_url?: string;
      protocol?: ProviderProtocol;
      metadata_vendor?: string;
      api_key?: string;
    },
  ) => Promise<boolean>;
  /** From createSettings().removeProvider. */
  onRemove: (provider: string) => Promise<boolean>;
  /** From createSettings().makeDefaultModel. */
  onDefault: (model: string) => Promise<boolean>;
  /** From createSettings().setModelOverrides. */
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  /** From createSettings().resetModelFields. */
  onResetModel: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  /** From createSettings().searchCatalog. */
  onSearchCatalog?: (query: string, protocol: ProviderProtocol) => Promise<CatalogModelMatch[]>;
  /** From createSettings().previewProvider. */
  onPreviewProvider: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
  /** From createSettings().refreshCatalog. */
  onCatalog: () => Promise<boolean>;
  /** From createSettings().createInvitation. */
  onInvite: (
    label: string,
    maxUses?: number,
    recipient?: string,
  ) => Promise<CreatedSpaceInvitation | null>;
  /** From createSettings().revokeInvitation. */
  onRevokeInvitation: (invitation: string) => Promise<boolean>;
  /** From createSettings().setUserRole. */
  onSetRole: (user: string, role: "admin" | "member") => Promise<boolean>;
  /** From createSettings().transferSpace. */
  onTransfer: (user: string) => Promise<boolean>;
  /** From createSettings().renameSpace. */
  onRenameSpace?: (name: string) => Promise<boolean>;
  /** From createSettings().setAllowPersonalProviders. */
  onAllowPersonalProviders?: (value: boolean) => Promise<boolean>;
  onRefreshMyUsage?: (period?: UsagePeriod, kind?: UsageKind) => Promise<void>;
  onRefreshSpaceUsage?: (period?: UsagePeriod) => Promise<void>;
  onRefreshSpaceQuota?: () => Promise<void>;
  onSetSpaceQuotaDefault?: (limitMicroUsd: number | null) => Promise<boolean>;
  onSetSpaceQuotaMember?: (
    userId: string,
    mode: MemberQuotaMode,
    limitMicroUsd: number | null,
  ) => Promise<boolean>;
  /** From createSettings().startAuthenticator. */
  onAuthenticatorStart: () => Promise<AuthenticatorSetup | null>;
  /** From createSettings().confirmAuthenticator. */
  onAuthenticatorConfirm: (code: string) => Promise<boolean>;
  /** From createSettings().removeAuthenticator. */
  onAuthenticatorRemove: (code: string) => Promise<boolean>;
  onRemoveImpact: (user: string) => Promise<DepartureImpact | null>;
  onRemoveMember: (user: string) => Promise<"removed" | "cleanup_pending" | false>;
  onLeaveImpact: () => Promise<DepartureImpact | null>;
  onLeave: () => Promise<"left" | "cleanup_pending" | false>;
  onLeaveSpace: (outcome: "left" | "cleanup_pending") => void;
  /** From createSettings().revokeSession. */
  onRevokeSession: (session: string) => Promise<boolean>;
  onRevokeOtherSessions: () => Promise<boolean>;
  /** From createSettings().refreshSessions. */
  onRefreshSessions: () => Promise<void>;
  /** From SettingsPage's shell-owned sign-out callback. */
  onSignOut: () => void;
  /** From SettingsPage's shell-owned session-expired callback. */
  onSessionExpired: () => void;
  /** From SettingsPage's shell-owned terminal sign-in page opener. */
  onEnterDeviceCode: () => void;
  /** From SettingsPage's shell-owned sign-out-everywhere callback. */
  onSignOutEverywhere: () => Promise<boolean>;
  /** From createSettings().changePassword. */
  onChangePassword: (current: string, next: string) => Promise<boolean>;
  /** Saves a User- or Space-scoped experimental feature toggle (`null` resets to default). */
  onSetLab?: (key: string, enabled: boolean | null) => Promise<boolean>;
  /** Retries reading the Space's feature-flag snapshot after a transient error. */
  onRetryFlags?: () => Promise<void>;
}

export interface SettingsDialogShellProps {
  vaultPanel: () => JSX.Element;
  /**
   * The Vault section owns its subpages, so the page it renders names the open
   * one, one action for it, and what Back does. Both widths read this head.
   */
  sectionHead?: () => SettingsSectionHead | null;
  /** The embedded Plugins section, rendered inside Settings. */
  pluginsPanel?: () => JSX.Element;
  pluginsHead?: () => SettingsSectionHead | null;
  /** The embedded Automations section, rendered inside Settings. */
  automationsPanel?: () => JSX.Element;
  automationsHead?: () => SettingsSectionHead | null;
  /** From SettingsPage's shell-owned section accessor. */
  section: SettingsSection | null;
  /** From SettingsPage's shell-owned section writer. */
  onSection: (section: SettingsSection | null) => void;
  /** From SettingsPage's narrow-viewport accessor. */
  mobile: boolean;
  /** From SettingsPage's device-push controller. */
  devicePush: DevicePushSettingController;
  /** From SettingsPage's shell-owned solo-Local posture. */
  soloLocal?: boolean;
  /** From SettingsPage's shell-owned Member count. */
  memberCount?: number;
  /** From SettingsPage's shell-owned Host identity. */
  hostIdentity?: HostMe | null;
  /** From SettingsPage's shell-owned Host identity writer. */
  onHostIdentityChange?: (identity: HostMe | null) => void;
  /** The command channel the Web search fold reads and writes through. */
  commands?: Commands;
  /** From SettingsPage's shell-owned sign-out self-lockout guard. */
  lockedOutIfSignedOut?: boolean;
  /** Reads and changes individual notification mutes through the same store as the menus. */
  notificationMuted?: (scope: NotificationScope) => boolean;
  notificationBusy?: (scope: NotificationScope) => boolean;
  onNotificationMute?: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  /** Whether this Deployment exposes WeChat or Telegram, so the three discovery entries appear. */
  channelsEnabled?: boolean;
  boards?: BoardView[];
  groups?: Group[];
  /** The desktop shell's companion settings, shared by Labs and Preferences. */
  companion?: CompanionSettingsController;
}

export interface SettingsDialogProps extends SettingsDialogShellProps {
  /** Property getters preserve Solid's original per-read reactivity. */
  state: SettingsDialogState;
  /** Callbacks keep their original identities and invocation timing. */
  actions: SettingsDialogActions;
}

// Keep section feedback and scrolling on the content side of the split. The
// navigation and its keyboard focus stay put even when a read or write fails.
function SettingsPane(props: {
  title: string;
  section: SettingsSection;
  error: string | null;
  note: string | null;
  onClose: () => void;
  children: JSX.Element;
}) {
  let pane: HTMLElement | undefined;
  createEffect(
    () => props.section,
    () => {
      if (pane) pane.scrollTop = 0;
    },
  );
  return (
    <div class="settings__content">
      <Show when={props.error}>
        <Banner tone="error" class="dialog__error">
          {props.error}
        </Banner>
      </Show>
      <Show when={props.note}>
        <p class="dialog__note" role="status">
          {props.note}
        </p>
      </Show>
      <section
        ref={pane}
        class={`settings__pane settings__pane--${props.section}`}
        aria-label={props.title}
        tabindex={-1}
      >
        <FaultBoundary onClose={props.onClose}>{props.children}</FaultBoundary>
      </section>
    </div>
  );
}

export default function SettingsDialog(props: SettingsDialogProps) {
  const ports = createLegacySettingsPorts(
    () => props.state,
    () => props.actions,
  );
  return (
    <SettingsPortsProvider value={ports}>
      <SettingsDialogContent
        vaultPanel={props.vaultPanel}
        sectionHead={props.sectionHead}
        pluginsPanel={props.pluginsPanel}
        pluginsHead={props.pluginsHead}
        automationsPanel={props.automationsPanel}
        automationsHead={props.automationsHead}
        section={props.section}
        onSection={props.onSection}
        mobile={props.mobile}
        devicePush={props.devicePush}
        soloLocal={props.soloLocal}
        memberCount={props.memberCount}
        hostIdentity={props.hostIdentity}
        onHostIdentityChange={props.onHostIdentityChange}
        commands={props.commands}
        lockedOutIfSignedOut={props.lockedOutIfSignedOut}
        notificationMuted={props.notificationMuted}
        notificationBusy={props.notificationBusy}
        onNotificationMute={props.onNotificationMute}
        channelsEnabled={props.channelsEnabled}
        boards={props.boards}
        groups={props.groups}
        companion={props.companion}
      />
    </SettingsPortsProvider>
  );
}

export function SettingsDialogContent(props: SettingsDialogShellProps) {
  const {
    core,
    preferences,
    approvals: approvalsPort,
    usage,
    models,
    computers,
    members,
    account,
    shell,
  } = useSettingsPorts();
  const companion = props.companion ?? createCompanionSettingsController();
  // Section state belongs to the dialog, so a phone's Back can unmount the
  // pane without losing a one-time invitation or an unfinished form.
  const sections = createSettingsSectionState();
  // The permissions page owns a tool-rules subpage and the drafts its leave
  // paths must not throw away. Both live at the dialog's lifetime so a phone's
  // Back can unmount the pane and reopen the page the User was reading.
  const approvals = sections.approvals;
  const [discardOpen, setDiscardOpen] = createSignal(false);
  let pendingDiscard: (() => void) | null = null;
  // The rule field the User was editing before a choice or Close took the
  // keyboard, so Keep editing gives it back rather than the control that
  // happened to open the question.
  let lastDraftField: HTMLElement | null = null;
  // Where the permissions page was scrolled to when a subpage or a Computer
  // detail took its place; closing that page returns to the same line.
  let approvalsScroll = 0;
  // The Computer detail page names where it came from, so its Back returns to
  // Permissions instead of the Computers list.
  const [computerOrigin, setComputerOrigin] = createSignal<"approvals" | "approvals-tools" | null>(
    null,
  );
  // The wide page keeps its own title in the scrolling pane, and the fixed head
  // names it only after that title has scrolled away.
  const [approvalsLifted, setApprovalsLifted] = createSignal(false);
  // A section that opens pages of its own declares the open page's head; both
  // widths read the same declaration.
  const [computersHead, setComputersHead] = createSignal<SettingsSectionHead | null>(null);
  const [invitationHead, setInvitationHead] = createSignal<SettingsSectionHead | null>(null);
  // Every section that owns an action declares it through the same head
  // protocol instead of portaling a control into the dialog header.
  const [usageHead, setUsageHead] = createSignal<SettingsSectionHead | null>(null);
  // Keep the entry address as well as the mounted workbench. Otherwise a
  // direct Personal link would switch to the Space scope behind the receipt.
  const [usageFromModels, setUsageFromModels] = createSignal<"models" | "personal-models" | null>(
    null,
  );
  let modelScroll = 0;
  let usageTrigger: HTMLButtonElement | undefined;
  const [channelsHead, setChannelsHead] = createSignal<SettingsSectionHead | null>(null);
  const [accountHead, setAccountHead] = createSignal<SettingsSectionHead | null>(null);
  // The one note above the panes. Sections keep their drafts and confirmations,
  // and tell the dialog when a write replaces or clears this shared message.
  const [note, setNote] = createSignal<string | null>(null);
  function noteFor(section: SettingsSection) {
    return (next: SectionNote | null) => {
      if (active() !== section) return;
      if (next === null) {
        setNote(null);
        return;
      }
      setNote(typeof next === "string" ? t(next) : t(next.key, next.params));
    };
  }

  // What the signed-in account may do here: the Space Owner and the Admins make
  // and revoke invitations, and only the Space Owner changes a role or
  // transfers the Space.
  const administers = () => core.account().is_admin;
  const ownerViewer = () => core.account().role === "owner";
  // Invitations need both the management right and the Deployment's own
  // answer: until that answer lands, the pane offers no invitation entry.
  const managesInvitations = () => administers() && core.deployment() != null;
  // A Local Deployment runs no Control Plane billing, so the priced Hosted
  // Compute surfaces stay hidden there. Newer Hosts name the mode; an older
  // answer leaves the surfaces in their default state.
  const localDeployment = () => isLocalDeployment(core.deployment());
  // The SSH form warns only when the Space's effective egress policy refuses
  // private endpoints; a Local Space, or a Hosted one with the override on,
  // keeps the neutral wording.
  const publicSshOnly = () => {
    const deployment = core.deployment() as
      | (DeploymentConfig & { allow_private_endpoints?: boolean })
      | null;
    return deployment?.allow_private_endpoints === false;
  };
  // What one section is called, in the User's words.
  function titleOf(section: SettingsSection): string {
    if (section === "account") {
      return soloLocal() ? t("settings.accountDevices") : t("settings.accountAndSecurity");
    }
    if (section === "members" && managesInvitations()) return t("settings.membersAndInvitations");
    if (section === "plugins") return t("plugins.title");
    if (section === "automations") return t("automations.title");
    return t(`settings.section.${section}`);
  }

  // Permissions is one section with an optional tool-rules subpage. Its own
  // page step plus any open layer are the phone Back steps it owns, and a
  // typed rule is a step too: a system Back must ask before it can close the
  // dialog over unsaved words.
  const approvalsHome = () => shown() === "approvals" && !approvals.toolsOpen();
  const approvalsCompactHead = () => !props.mobile && approvalsHome();

  function approvalsPane(): HTMLElement | undefined {
    return panel?.querySelector<HTMLElement>(".settings__pane") ?? undefined;
  }

  function approvalsDepth(): 0 | 1 | 2 {
    if (shown() !== "approvals") return 0;
    const page = approvals.toolsOpen() || approvals.dirty() ? 1 : 0;
    const layer = discardOpen() || approvals.layerOpen() ? 1 : 0;
    return Math.min(2, page + layer) as 0 | 1 | 2;
  }

  function openApprovalsTools() {
    if (shown() !== "approvals" || approvals.toolsOpen()) return;
    approvalsScroll = approvalsPane()?.scrollTop ?? 0;
    approvals.setToolsOpen(true);
    queueMicrotask(() => {
      const pane = approvalsPane();
      if (pane) pane.scrollTop = 0;
      panel?.querySelector<HTMLElement>(".settings__back")?.focus({ preventScroll: true });
    });
  }

  function closeApprovalsTools() {
    if (!approvals.toolsOpen()) return;
    approvals.setToolsOpen(false);
    queueMicrotask(() => {
      const pane = approvalsPane();
      if (pane) {
        pane.scrollTop = approvalsScroll;
        setApprovalsLifted(pane.scrollTop > 40);
      }
    });
    // The section returns the keyboard to the "Manage rules" control that
    // opened the page; the shell only restores the reading position.
  }

  function requestDiscard(proceed: () => void) {
    pendingDiscard = proceed;
    setDiscardOpen(true);
  }

  function keepEditing() {
    pendingDiscard = null;
    setDiscardOpen(false);
    const field = lastDraftField;
    if (field?.isConnected) {
      queueMicrotask(() => field.focus({ preventScroll: true }));
    }
  }

  function discardAndLeave() {
    const proceed = pendingDiscard;
    pendingDiscard = null;
    setDiscardOpen(false);
    approvals.discardDrafts();
    proceed?.();
  }

  // Leaving Permissions never loses a typed rule without asking. Close,
  // Escape, Back, a section switch, and opening a Computer all ask one
  // question, and a write on its way holds the page until it lands.
  function guardedApprovalsLeave(proceed: () => void) {
    if (shown() !== "approvals") {
      proceed();
      return;
    }
    if (approvals.saving()) return;
    if (!approvals.dirty()) {
      proceed();
      return;
    }
    requestDiscard(proceed);
  }

  // One step Back inside Permissions: its top layer first, then the tool
  // rules, then the draft question, then the section list.
  function approvalsBack() {
    if (approvals.saving()) return;
    if (discardOpen()) {
      keepEditing();
      return;
    }
    if (approvals.layerOpen()) {
      closeShortcutLayer();
      return;
    }
    if (approvals.dirty()) {
      requestDiscard(approvals.toolsOpen() ? closeApprovalsTools : leaveApprovalsToSections);
      return;
    }
    if (approvals.toolsOpen()) {
      closeApprovalsTools();
      return;
    }
    leaveApprovalsToSections();
  }

  function approvalsHead(): SettingsSectionHead | null {
    if (shown() !== "approvals") return null;
    const depth = approvalsDepth();
    if (depth === 0) return null;
    const tools = approvals.toolsOpen();
    return {
      ...(tools
        ? {
            title: t("settings.approvals.tools.title"),
            backLabel: t("settings.approvals.tools.back"),
          }
        : {}),
      // A wide main page keeps its title in the scrolling pane, so only the
      // tool page puts a Back in the fixed head there.
      ...(tools || props.mobile ? { onBack: approvalsBack } : {}),
      backDisabled: approvals.saving(),
      subpageDepth: depth,
    };
  }

  // Back to the section list walks out the steps the page pushed first, so the
  // list lands on the Settings entry instead of a stale subpage entry.
  function leaveApprovalsToSections() {
    if (props.mobile && pushedSteps > 0) {
      pendingBackToSections = true;
      history.go(-pushedSteps);
      return;
    }
    backToSectionsNow();
  }

  // The detail owns all its exits (including Escape). Return on deselection,
  // so the header, system Back, and keyboard all reach the same origin.
  createEffect(
    () =>
      computerOrigin() === "approvals" &&
      shown() === "computers" &&
      sections.computers.selectedComputer() === null,
    (closed) => {
      if (closed) returnToApprovalsFromComputer();
    },
  );

  function withComputerOrigin(head: SettingsSectionHead | null): SettingsSectionHead | null {
    if (computerOrigin() === "approvals") {
      if (head === null || head.onBack === undefined) return head;
      if (head.subpageDepth !== 1 || sections.computers.selectedComputer() === null) return head;
      return { ...head, backLabel: t("settings.approvals.tools.back") };
    }
    if (
      computerOrigin() === "approvals-tools" &&
      shown() === "computers" &&
      sections.computers.selectedComputer() === null &&
      !sections.computers.addOpen()
    ) {
      return {
        ...(head ?? {}),
        backLabel: t("settings.approvals.tools.back"),
        onBack: returnToApprovalsFromComputer,
        subpageDepth: 1,
      };
    }
    return head;
  }

  function openComputerFromApprovals(computer: string) {
    guardedApprovalsLeave(() => {
      approvalsScroll = approvalsPane()?.scrollTop ?? 0;
      setComputerOrigin("approvals");
      sections.computers.setSelectedComputer(computer);
      openSectionFromSubpage("computers");
    });
  }

  // The add-rule form's "Go to computer settings" opens the Computers
  // directory without discarding the draft. Back returns to the same tools
  // page, restores its scroll, and puts the keyboard back on that entry.
  function openComputersFromApprovalsTools() {
    if (shown() !== "approvals" || !approvals.toolsOpen()) return;
    approvalsScroll = approvalsPane()?.scrollTop ?? 0;
    setComputerOrigin("approvals-tools");
    const open = () => openSectionNow("computers");
    if (props.mobile && pushedSteps > 0) {
      pendingLeave = open;
      history.go(-pushedSteps);
    } else {
      open();
    }
  }

  function returnToApprovalsFromComputer() {
    const origin = untrack(computerOrigin);
    setComputerOrigin(null);
    openSectionNow("approvals");
    queueMicrotask(() => {
      const pane = approvalsPane();
      if (pane) {
        pane.scrollTop = approvalsScroll;
        setApprovalsLifted(pane.scrollTop > 40);
      }
      if (origin === "approvals-tools") {
        const trigger = pane?.querySelector<HTMLElement>(".approvals-hosted .btn");
        if (trigger?.isConnected) {
          trigger.focus({ preventScroll: true });
          return;
        }
      }
      pane?.focus({ preventScroll: true });
    });
  }

  // One declarative head for the right pane: the page title, an optional Back,
  // and at most one action. A section that opens pages of its own names the
  // open one; a plain section contributes only its action, if it has one.
  const modelsHead: SettingsSectionHead = {
    action: (
      <Button
        ref={(el) => {
          usageTrigger = el;
        }}
        class="models-usage-link"
        icon="chart"
        variant="ghost"
        size="sm"
        onClick={() => {
          modelScroll = panel?.querySelector(".settings__pane")?.scrollTop ?? 0;
          setUsageFromModels(props.section === "personal-models" ? "personal-models" : "models");
          openSection("usage");
        }}
      >
        {t("settings.models.usage.link")}
      </Button>
    ),
  };
  function returnToModels() {
    openSection(usageFromModels() ?? "models");
    queueMicrotask(() => {
      const pane = panel?.querySelector(".settings__pane");
      if (pane) pane.scrollTop = modelScroll;
      usageTrigger?.focus({ preventScroll: true });
    });
  }
  const sectionHead = (): SettingsSectionHead | null => {
    switch (shown()) {
      case "approvals":
        return approvalsHead();
      case "computers":
        return withComputerOrigin(computersHead());
      case "members":
        return managesInvitations() ? invitationHead() : null;
      case "usage":
        return usageFromModels()
          ? {
              title: t("settings.models.usage.link"),
              backLabel: t("settings.models.usage.back"),
              onBack: returnToModels,
              subpageDepth: 1,
            }
          : usageHead();
      case "models":
        return core.providers().length > 0 ? modelsHead : null;
      case "channels":
        return channelsHead();
      case "account":
        return accountHead();
      case "vault":
        return props.sectionHead?.() ?? null;
      case "plugins":
        return props.pluginsHead?.() ?? null;
      case "automations":
        return props.automationsHead?.() ?? null;
      default:
        return null;
    }
  };

  // The phone's subpage stack lives in browser history, so the system Back
  // steps one page at a time and matches the dialog's own Back control.
  const subpageSession = newSettingsSubpageSession();
  const modelDialogShown = () =>
    (shown() === "models" && sections.models.hasDialog()) ||
    (shown() === "usage" && selectedPrice() !== null);
  const subpageDepth = (): 0 | 1 | 2 => {
    if (!props.mobile) return 0;
    if (shown() === "approvals") return approvalsDepth();
    if (modelDialogShown()) return shown() === "usage" && usageFromModels() ? 2 : 1;
    return sectionHead()?.subpageDepth ?? 0;
  };
  let pushedSteps = 0;
  let closingAll = false;
  let syncingDepth = false;
  let pendingLeave: (() => void) | null = null;
  let pendingBackToSections = false;
  // The Settings dialog owns a history entry of its own when it opened on a
  // phone (or from a Settings address); a dialog opened on a wide window does
  // not, so its close walks back only the entries its subpages pushed.
  let settingsHasEntry = window.history.state?.settings === true;

  function recordedDepth(): 0 | 1 | 2 {
    return recordedSettingsSubpage(window.history.state, subpageSession);
  }

  function backOnePage() {
    const head = sectionHead();
    if (!head) {
      backToSections();
      return;
    }
    if (head.backDisabled) return;
    if (props.mobile && subpageDepth() > 0) {
      if (recordedDepth() > 0 && !syncingDepth) {
        history.back();
        return;
      }
      head.onBack?.();
      return;
    }
    if (head.onBack) head.onBack();
    else backToSections();
  }

  // Closing from a subpage must leave every pushed subpage step in one walk;
  // a single Back would only return to the previous subpage.
  function closeDialogNow() {
    disarmSettingsConfirmations(sections);
    if (props.mobile && pushedSteps > 0) {
      shell.requestAccountFocus();
      closingAll = true;
      history.go(-(pushedSteps + (settingsHasEntry ? 1 : 0)));
      return;
    }
    shell.onClose();
  }

  // Close asks the same discard question Back does: a rule the User typed is
  // never dropped silently by the corner control or the scrim.
  function closeDialog() {
    guardedApprovalsLeave(closeDialogNow);
  }

  // Opening a Bot's Chat replaces the Settings entry itself, so from a phone
  // subpage the dialog first steps back to its own entry; otherwise the stale
  // Settings entry would sit under the Chat and Back would reopen it.
  function openDesktopFromSubpage(bot: string) {
    if (!props.mobile || pushedSteps === 0) {
      computers.onOpenDesktop(bot);
      return;
    }
    pendingLeave = () => computers.onOpenDesktop(bot);
    history.go(-pushedSteps);
  }

  // Switching to another Settings section from a phone subpage must first
  // unwind the subpage's pushed history entries so the new section replaces
  // the Settings entry itself instead of overwriting the subpage entry and
  // leaving the previous section underneath.
  function openSectionFromSubpage(section: SettingsSection) {
    if (!props.mobile || pushedSteps === 0) {
      openSection(section);
      return;
    }
    pendingLeave = () => openSection(section);
    history.go(-pushedSteps);
  }

  function onSettingsPopState() {
    if (!props.mobile) return;
    if (pendingLeave !== null) {
      const leave = pendingLeave;
      pendingLeave = null;
      pushedSteps = 0;
      leave();
      return;
    }
    if (closingAll) {
      closingAll = false;
      return;
    }
    if (pendingBackToSections) {
      pendingBackToSections = false;
      pushedSteps = 0;
      backToSectionsNow();
      return;
    }
    const recorded = recordedDepth();
    const wasSyncing = syncingDepth;
    if (wasSyncing) {
      syncingDepth = false;
      pushedSteps = recorded;
    }
    const depth = subpageDepth();
    if (wasSyncing) {
      if (depth > recorded) {
        // The page stepped deeper while a history unwind was still landing:
        // put the subpage's entries back on top of the entry it landed on.
        for (let next = recorded + 1; next <= depth; next += 1) {
          pushSettingsSubpage(subpageSession, next as 1 | 2);
        }
        pushedSteps = depth;
      } else if (depth < recorded) {
        syncingDepth = true;
        history.go(-(recorded - depth));
      }
      return;
    }
    if (recorded >= depth) {
      // Forward, or a destination inside the page already shown: keep the
      // dialog's page and follow the landed entry's step count.
      pushedSteps = recorded;
      return;
    }
    if (modelDialogShown()) {
      // Back belongs to the topmost layer, just like Escape. A busy editor,
      // an open picker or a discard confirmation still owns the current step.
      pushedSteps = recorded;
      closeShortcutLayer();
      if (modelDialogShown()) {
        pushSettingsSubpage(subpageSession, depth as 1 | 2);
        pushedSteps = depth;
      }
      return;
    }
    if (shown() === "approvals" && (discardOpen() || approvals.layerOpen())) {
      // The page's own layer is the step that was left: close it, and restore
      // the step if it refused to close (a busy picker keeps its place).
      pushedSteps = recorded;
      closeShortcutLayer();
      if ((discardOpen() || approvals.layerOpen()) && subpageDepth() > recorded) {
        for (let next = recorded + 1; next <= subpageDepth(); next += 1) {
          pushSettingsSubpage(subpageSession, next as 1 | 2);
        }
        pushedSteps = subpageDepth();
      }
      return;
    }
    const head = sectionHead();
    if (depth > 0 && head?.backDisabled) {
      // A write owns the subpage: put its step back so another Back waits too.
      pushSettingsSubpage(subpageSession, depth as 1 | 2);
      pushedSteps = depth;
      return;
    }
    pushedSteps = recorded;
    if (depth > 0) head?.onBack?.();
  }

  onSettled(() => {
    window.addEventListener("popstate", onSettingsPopState);
    return () => window.removeEventListener("popstate", onSettingsPopState);
  });

  // Keep the last rule field the User typed in, so the discard question's
  // Keep editing returns the keyboard there even after a choice took it.
  onSettled(() => {
    const rememberDraftField = (event: FocusEvent) => {
      const target = event.target;
      if (!(target instanceof HTMLElement) || !target.closest(".approvals-section")) return;
      if (target instanceof HTMLTextAreaElement) {
        lastDraftField = target;
        return;
      }
      if (
        target instanceof HTMLInputElement &&
        !["checkbox", "radio", "button", "submit", "reset", "range", "file", "color"].includes(
          target.type,
        )
      ) {
        lastDraftField = target;
      }
    };
    document.addEventListener("focusin", rememberDraftField);
    return () => document.removeEventListener("focusin", rememberDraftField);
  });

  // Whether this User may read one section. A section this build does not know
  // is never readable, so a step an older client wrote falls back to the first
  // section. A User who is neither the Space Owner nor an Admin sees no Space
  // Computers or Invitations section: those lists belong to the accounts that
  // administer the Space.
  const derivedMemberCount = () =>
    core.usersStatus() === "ready"
      ? core.users().length
      : Math.max(core.users().length, core.knownMemberCount() ?? 0);
  const memberCount = () => props.memberCount ?? derivedMemberCount();
  const multiMember = () => memberCount() > 1;
  // The one derived state for every personal-Local subtraction in this dialog.
  // A historical Local Space with more Members, and every Hosted Deployment,
  // keep their collaboration sections.
  const soloLocal = () => props.soloLocal ?? isSoloLocal(core.deployment(), memberCount());
  const allowPersonal = () => models.allowPersonalProviders() ?? true;

  // A bill can outlive its Provider. Never resolve an old charge against a
  // different connection just because its display name happens to match.
  const [editingPrice, setEditingPrice] = createSignal<
    (UsageModelPriceTarget & { modelId: string }) | null
  >(null);
  function priceSource(target: UsageModelPriceTarget) {
    const provider = core
      .providers()
      .find((p) => p.id === target.providerId && (p.scope ?? "space") === target.scope);
    if (!provider) return null;
    const model = core
      .models()
      .find(
        (m) =>
          m.provider === provider.id &&
          m.name === target.modelName &&
          (m.scope ?? provider.scope ?? "space") === target.scope,
      );
    if (!model || isVoiceOnlyModel(model)) return null;
    const editable =
      target.scope === "personal" ? allowPersonal() : target.scope === "space" && administers();
    return { provider, model, editable };
  }
  function modelPrice(target: UsageModelPriceTarget) {
    const source = priceSource(target);
    if (!source) return null;
    return {
      pricing: source.model.pricing ?? null,
      onEdit: source.editable
        ? () => setEditingPrice({ ...target, modelId: source.model.id })
        : undefined,
    };
  }
  function selectedPrice() {
    const target = editingPrice();
    const source = target && priceSource(target);
    return source?.editable && source.model.id === target?.modelId ? source : null;
  }
  const hasSpaceComputers = () =>
    computers.computersCapability().hosted_computers || computers.adminComputers().length > 0;
  // Hosted Deployments keep the Account and its security in the Console, so the
  // navigation links there instead of managing it inline here. A Local
  // Deployment has no Console and keeps the Account pane this dialog renders.
  const consoleAccountUrl = () => {
    const deployment = core.deployment();
    if (!deployment || localDeployment()) return null;
    return consoleUrl(deployment, "account");
  };

  const showMembers = () => !soloLocal();

  const hasLabsSection = () =>
    labsSectionVisible({
      labs: preferences.labs(),
      copyMap: preferences.labCopy(),
      soloLocal: soloLocal(),
      desktop: companion.desktop(),
      companionSupported: companion.settings()?.supported === true,
      flagsStatus: preferences.flagsStatus(),
    });

  const reads = (section: SettingsSection) => {
    // Only a Local Deployment manages its Account here; a Hosted one manages it
    // in the Console.
    if (section === "account") return localDeployment();
    if (!SETTINGS_NAV_MAIN.includes(section) && !SETTINGS_NAV_GOVERNANCE.includes(section)) {
      return false;
    }
    if (section === "members") return showMembers();
    if (section === "labs") return hasLabsSection();
    return true;
  };

  const orderedSections = () => [...SETTINGS_NAV_MAIN, ...SETTINGS_NAV_GOVERNANCE];

  // Two untitled rows groups: the everyday destinations lead, then governance
  // and account under the nav's separator. A group with no readable row draws
  // nothing. A personal Local Space simply has fewer rows in the same places.
  const groups = () =>
    [SETTINGS_NAV_MAIN, SETTINGS_NAV_GOVERNANCE]
      .map((ids) => ids.filter(reads).map((section) => ({ section, icon: SECTION_ICON[section] })))
      .filter((entries) => entries.length > 0);

  // The first section this User may read, which is where the pane starts and
  // where a section this build or this role no longer shows falls back to.
  const firstVisible = (): SettingsSection => orderedSections().find(reads) ?? "preferences";

  // The section the pane shows. A page that has not chosen one yet shows the
  // first section, which is where its list starts. A section this User may not
  // read — a remembered Space Computers or Invitations choice after a role
  // change, or a step an older client wrote — falls back to that first section
  // rather than leaving the pane empty. A legacy name lands on the row that
  // absorbed it, while the Workbench and Preferences read the direct address
  // below for their initial scope and in-page anchor.
  const shown = (): SettingsSection => {
    const addressed = effectiveSettingsSection(props.section, soloLocal());
    const resolved = addressed === null ? null : canonicalSettingsSection(addressed);
    // A cold deep link to the Labs page waits for the first feature-flag
    // snapshot (and the desktop companion read) before deciding whether the
    // page stays; never flash Preferences underneath the Labs address.
    if (
      resolved === "labs" &&
      !hasLabsSection() &&
      (!companion.ready() || preferences.flagsStatus() === "idle")
    ) {
      return "labs";
    }
    return resolved !== null && reads(resolved) ? resolved : firstVisible();
  };
  // Leaving Usage, a deleted source or a revoked permission ends the edit.
  // A later refresh must not bring an old price draft back over another page.
  createEffect(
    () => editingPrice() !== null && (shown() !== "usage" || selectedPrice() === null),
    (stale) => {
      if (stale) setEditingPrice(null);
    },
  );
  // The direct address before it resolves to a navigation row.
  const addressedSection = (): SettingsSection | null =>
    effectiveSettingsSection(props.section, soloLocal());
  // A legacy Space address still selects the Space scope of its unified page
  // when this reader may see that scope; otherwise the Workbench starts on
  // the personal one and offers no switch.
  const initialComputerScope = (): "space" | "personal" | undefined => {
    if (addressedSection() !== "space-computers") return undefined;
    return !soloLocal() && administers() && hasSpaceComputers() ? "space" : undefined;
  };
  const initialUsageScope = (): "space" | "personal" | undefined => {
    if (addressedSection() !== "space-usage") return undefined;
    return !soloLocal() && administers() && multiMember() ? "space" : undefined;
  };
  // A one-shot anchor request from another surface (the Automations page's
  // throttled row) waits until Preferences shows, is consumed once, and lives
  // only while the dialog stays on Preferences.
  const [requestedPreferencesAnchor, setRequestedPreferencesAnchor] =
    createSignal<PreferencesAnchorRequest | null>(null);
  createEffect(
    () => {
      const request = preferencesAnchorRequest();
      if (request === null || shown() !== "preferences") return null;
      return request;
    },
    (request) => {
      if (request === null) return;
      if (!consumePreferencesAnchor(request.request)) return;
      setRequestedPreferencesAnchor(request);
    },
  );
  createEffect(
    () => shown(),
    (section) => {
      if (section !== "preferences") setRequestedPreferencesAnchor(null);
    },
  );
  // The Preferences group a legacy address names: Notifications, or the
  // Experimental features group (the merged Labs group in a personal Local
  // Space), or the group a navigation target requested. The URL stays as
  // addressed; only the scroll target changes.
  const preferencesAnchor = (): PreferencesFocusAnchor | null => {
    if (shown() !== "preferences") return null;
    const requested = requestedPreferencesAnchor();
    if (requested !== null) return requested.anchor;
    if (props.section === "notifications") return "notifications";
    return null;
  };
  // A role change can replace the visible pane without going through a row's
  // Back or selection. Disarm whatever confirmation that pane held, while
  // keeping its drafts for if the User regains the section.
  createEffect(
    () => ({
      section: shown(),
      administers: administers(),
    }),
    () => disarmSettingsConfirmations(sections),
  );
  // The section the list marks as the one open. A narrow viewport starts on the
  // list, where no section is open yet.
  const active = (): SettingsSection | null =>
    props.section === null ? (props.mobile ? null : firstVisible()) : shown();

  // The note above the panes belongs to the section that wrote it. Changing
  // sections drops it, so a save from one section never reads as another's.
  createEffect(
    () => shown(),
    (section) => {
      setNote(null);
      if (section !== "models") sections.models.closeDialogs();
      // Leaving Permissions ends its tool page and returns it to the main
      // page next time; a typed rule keeps its own confirmation path.
      if (section !== "approvals") {
        if (section !== "computers" || untrack(computerOrigin) !== "approvals-tools") {
          approvals.setToolsOpen(false);
          approvals.toolsForm.reset();
        }
        setApprovalsLifted(false);
      }
      if (section !== "computers") setComputerOrigin(null);
    },
  );

  let panel: HTMLDivElement | undefined;
  let closeButton: HTMLButtonElement | undefined;

  function onNavKeyDown(event: KeyboardEvent) {
    if (
      event.key !== "ArrowDown" &&
      event.key !== "ArrowUp" &&
      event.key !== "Home" &&
      event.key !== "End"
    ) {
      return;
    }
    const nav = event.currentTarget as HTMLElement;
    const items = Array.from(nav.querySelectorAll<HTMLButtonElement>(".settings__item"));
    const index = items.indexOf(document.activeElement as HTMLButtonElement);
    if (items.length === 0 || index === -1) return;
    event.preventDefault();
    const next =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? items.length - 1
          : event.key === "ArrowDown"
            ? (index + 1) % items.length
            : (index - 1 + items.length) % items.length;
    items[next]?.focus();
  }

  // A narrow viewport replaces the list with the section the User chose. Back
  // sits in the fixed head, so it stays in place while the section scrolls; it
  // returns the keyboard to the row that opened the section.
  function openSectionNow(section: SettingsSection) {
    disarmSettingsConfirmations(sections);
    if (section !== "usage") setUsageFromModels(null);
    props.onSection(section);
    if (props.mobile) {
      queueMicrotask(() => panel?.querySelector<HTMLElement>(".settings__back")?.focus());
    }
  }

  // A section switch is a leave path like any other: Permissions asks before a
  // typed rule goes away with it.
  function openSection(section: SettingsSection) {
    if (section === "approvals") {
      openSectionNow(section);
      return;
    }
    guardedApprovalsLeave(() => openSectionNow(section));
  }

  function backToSectionsNow() {
    const section = active();
    disarmSettingsConfirmations(sections);
    props.onSection(null);
    queueMicrotask(() =>
      panel?.querySelector<HTMLElement>(`.settings__item[data-section="${section}"]`)?.focus(),
    );
  }

  function backToSections() {
    guardedApprovalsLeave(backToSectionsNow);
  }

  // A bill reached from Models is one step deep. Opening Usage directly from
  // navigation retains the ordinary Settings back stack.
  createEffect(
    () => usageFromModels() && shown() === "usage",
    (nested) =>
      nested ? openShortcutLayer({ id: "models-usage", close: backOnePage }) : undefined,
  );

  // The permissions page's own Escape step: with its tool rules open or a
  // rule typed, one press moves one page (or asks) instead of closing the
  // dialog. Its pickers and confirmations register above it, the app's
  // Settings layer stays below, so a press always closes exactly one surface.
  // The layer is put back after a press that only asks or waits, so a second
  // press is intercepted the same way.
  createEffect(
    () =>
      shown() === "approvals" && (approvals.toolsOpen() || approvals.dirty() || approvals.saving()),
    (ownsEscape) => {
      if (!ownsEscape) return;
      const layer = {
        id: "approvals-page",
        close: () => {
          if (approvals.saving() || approvals.layerOpen() || discardOpen()) {
            if (discardOpen()) keepEditing();
            release = openShortcutLayer(layer);
            return;
          }
          if (approvals.toolsOpen()) {
            if (approvals.dirty()) {
              release = openShortcutLayer(layer);
              requestDiscard(closeApprovalsTools);
            } else {
              closeApprovalsTools();
            }
            return;
          }
          release = openShortcutLayer(layer);
          requestDiscard(closeDialogNow);
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  // The wide page keeps its title in the scrolling pane; once that title
  // scrolls away the fixed head names the page, so the title stays pinned.
  createEffect(
    () => !props.mobile && shown() === "approvals" && !approvals.toolsOpen(),
    (pinTitle) => {
      if (!pinTitle) {
        setApprovalsLifted(false);
        return;
      }
      const pane = approvalsPane();
      if (!pane) return;
      const update = () => setApprovalsLifted(pane.scrollTop > 40);
      update();
      pane.addEventListener("scroll", update, { passive: true });
      return () => pane.removeEventListener("scroll", update);
    },
  );

  // Registered after the section state above exists: the effect reads the
  // open subpage through the same derived section the pane shows.
  createEffect(
    () => (props.mobile ? subpageDepth() : null),
    (depth) => {
      if (
        depth === null ||
        closingAll ||
        syncingDepth ||
        pendingLeave !== null ||
        pendingBackToSections
      )
        return;
      if (!settingsHasEntry) {
        settingsHasEntry = window.history.state?.settings === true;
        if (!settingsHasEntry) return;
      }
      const recorded = recordedDepth();
      if (depth > recorded) {
        for (let next = recorded + 1; next <= depth; next += 1) {
          pushSettingsSubpage(subpageSession, next as 1 | 2);
        }
        pushedSteps += depth - recorded;
        return;
      }
      if (depth < recorded) {
        // A child's own Save, Done, or Cancel left the subpage; drop the history
        // entry it pushed so the next Back does not revisit the finished page.
        syncingDepth = true;
        history.go(-(recorded - depth));
      }
    },
  );

  return (
    <DialogShell
      title={
        props.mobile && props.section !== null
          ? (sectionHead()?.title ?? titleOf(active() ?? shown()))
          : t("settings.title")
      }
      titleId="settings-title"
      closeLabel={t("settings.close")}
      size="wide"
      class={`settings${shown() === "approvals" ? " settings--approvals" : ""}${
        shown() === "approvals" && approvals.toolsOpen() ? " settings--tools" : ""
      }${shown() === "approvals" && !props.mobile ? " settings--approvals-wide" : ""}${
        approvalsLifted() ? " settings--lifted" : ""
      }${sectionHead()?.centered ? " settings--centered" : ""}`}
      busy={core.busy()}
      closeDisabled={shown() === "approvals" && (approvals.saving() || discardOpen())}
      rawBody
      escapeLayer={false}
      inertSiblings
      restoreFocus={null}
      panelRef={(element) => {
        panel = element;
      }}
      closeRef={(element) => {
        closeButton = element;
      }}
      initialFocus={() => closeButton}
      onClose={closeDialog}
      headerStart={
        <Show when={props.mobile && props.section !== null}>
          <IconButton
            icon="chevron-left"
            label={sectionHead()?.backLabel ?? t("settings.back")}
            class="page__back settings__back"
            disabled={sectionHead()?.backDisabled}
            data-plugins-back={
              shown() === "plugins" && sectionHead()?.onBack !== undefined ? "" : undefined
            }
            onClick={backOnePage}
          />
        </Show>
      }
      headerActions={
        <>
          <Show when={!props.mobile}>
            <Show
              when={approvalsCompactHead()}
              fallback={
                <PageHeader
                  variant="subpage"
                  class={`settings__head${
                    sectionHead()?.centered ? " settings__head--centered" : ""
                  }`}
                  title={sectionHead()?.title ?? titleOf(active() ?? shown())}
                  titleClass="settings__heading"
                  onBack={sectionHead()?.onBack}
                  backDisabled={sectionHead()?.backDisabled}
                  backLabel={sectionHead()?.backLabel ?? t("settings.back")}
                  backClass="settings__back"
                  backDataAttr={
                    shown() === "plugins" && sectionHead()?.onBack !== undefined
                      ? "data-plugins-back"
                      : undefined
                  }
                  actions={sectionHead()?.action}
                  actionClass="settings__actions"
                />
              }
            >
              {/* The wide page already carries its heading in the pane; this
                  pinned copy appears only after that title scrolls away. */}
              <div
                class={`settings__permissions-head${
                  approvalsLifted() ? " settings__permissions-head--lifted" : ""
                }`}
                aria-hidden="true"
              >
                <span class="settings__permissions-head-title">{titleOf("approvals")}</span>
              </div>
            </Show>
          </Show>
          <Show when={props.mobile}>
            <Show when={sectionHead()?.action}>
              {(action) => <div class="settings__actions">{action()}</div>}
            </Show>
          </Show>
        </>
      }
    >
      <div class="settings__body">
        <Show when={!props.mobile || props.section === null}>
          <nav class="settings__nav" aria-label={t("settings.sections")} onKeyDown={onNavKeyDown}>
            <For each={groups()}>
              {(entries) => (
                <div class="settings__group">
                  <For each={entries}>
                    {(entry) => (
                      <button
                        class={`settings__item${active() === entry.section ? " is-active" : ""}`}
                        type="button"
                        data-section={entry.section}
                        aria-current={active() === entry.section ? "page" : undefined}
                        onClick={() => {
                          setUsageFromModels(null);
                          openSection(entry.section);
                        }}
                      >
                        <Icon name={entry.icon} size="sm" />
                        <span class="settings__item-name">{titleOf(entry.section)}</span>
                        <Show when={props.mobile}>
                          <Icon name="chevron-right" size="sm" />
                        </Show>
                      </button>
                    )}
                  </For>
                </div>
              )}
            </For>
            <Show when={consoleAccountUrl()}>
              {(url) => (
                <div class="settings__nav-foot">
                  <a class="settings__nav-link" href={url()}>
                    <Icon name="key" size="sm" />
                    <span class="settings__item-name">{t("settings.account.console")}</span>
                  </a>
                </div>
              )}
            </Show>
          </nav>
        </Show>

        <Show when={!props.mobile || props.section !== null}>
          <SettingsPane
            title={titleOf(shown())}
            section={shown()}
            error={core.error()}
            note={note()}
            onClose={closeDialog}
          >
            {/* The wide page's one title: the shell draws it above the
                section and the fixed head takes over once it scrolls away. */}
            <Show when={!props.mobile && shown() === "approvals" && !approvals.toolsOpen()}>
              <h2 class="settings__page-title">{titleOf("approvals")}</h2>
            </Show>
            <PreferencesSection
              shown={shown() === "preferences"}
              inFlightMode={preferences.inFlightMode()}
              busy={core.busy()}
              onInFlightMode={preferences.onInFlightMode}
              onNote={noteFor("preferences")}
              soloLocal={soloLocal()}
              memberCount={memberCount()}
              spaceLimits={preferences.spaceLimits()}
              canEditSpaceLimits={administers()}
              onSetSpaceLimits={preferences.onSetSpaceLimits}
              labs={preferences.labs()}
              companion={companion}
              focusAnchor={preferencesAnchor()}
              focusAnchorRequest={requestedPreferencesAnchor()?.request ?? 0}
              notificationsState={sections.notifications}
              spaceMuted={preferences.spaceMuted()}
              onSpaceMuted={preferences.onSpaceMuted}
              devicePush={props.devicePush}
              deployment={core.deployment()}
              bots={core.bots()}
              boards={props.boards}
              groups={props.groups}
              notificationMuted={props.notificationMuted}
              notificationBusy={props.notificationBusy}
              onNotificationMute={props.onNotificationMute}
              spaceName={core.deployment()?.space_name ?? null}
              spaceNameDraft={sections.members.spaceNameDraft}
              onSpaceNameDraft={sections.members.setSpaceNameDraft}
              canRenameSpace={
                soloLocal() && ownerViewer() && preferences.onRenameSpace !== undefined
              }
              onRenameSpace={preferences.onRenameSpace}
            />

            <LabsSection
              shown={shown() === "labs"}
              labs={preferences.labs()}
              status={preferences.flagsStatus()}
              busy={core.busy()}
              soloLocal={soloLocal()}
              memberCount={memberCount()}
              copyMap={preferences.labCopy()}
              armedDisable={sections.labs.armedDisable}
              setArmedDisable={sections.labs.setArmedDisable}
              onSetLab={preferences.onSetLab}
              onRetry={preferences.onRetryFlags}
              companion={companion}
              focusSpace={props.section === "space-labs" && !soloLocal()}
            />

            <ApprovalsSection
              shown={shown() === "approvals"}
              account={core.account()}
              busy={core.busy()}
              approvalMode={approvalsPort.approvalMode()}
              autoReviewAvailable={approvalsPort.autoReviewAvailable()}
              reviewModelConfigured={approvalsPort.reviewModelConfigured()}
              reviewModelEffective={approvalsPort.reviewModelEffective()}
              approvalExceptions={approvalsPort.approvalExceptions()}
              providers={core.providers()}
              models={core.models()}
              computers={core.computers()}
              bots={core.bots()}
              users={core.users()}
              rules={approvalsPort.rules()}
              rulesStatus={approvalsPort.rulesStatus()}
              soloLocal={soloLocal()}
              onApprovalMode={approvalsPort.onApprovalMode}
              onReviewModel={approvalsPort.onReviewModel}
              onAddException={approvalsPort.onAddException}
              onRemoveException={approvalsPort.onRemoveException}
              onToggleException={approvalsPort.onToggleException}
              onAddRule={approvalsPort.onAddRule}
              onOpenComputer={openComputerFromApprovals}
              onOpenComputers={openComputersFromApprovalsTools}
              onSetExecutionPolicy={approvalsPort.onSetExecutionPolicy}
              onRefreshRules={approvalsPort.onRefreshRules}
              onRemoveRules={approvalsPort.onRemoveRules}
              toolsOpen={approvals.toolsOpen()}
              onOpenTools={() => guardedApprovalsLeave(openApprovalsTools)}
              toolsForm={approvals.toolsForm}
              onDraftChange={(state) => {
                approvals.setDirty(state.dirty);
                approvals.setSaving(state.saving);
                approvals.setRuleDirty(state.ruleDirty === true);
              }}
              onLayerChange={approvals.setLayerOpen}
              discardToken={approvals.discardToken()}
            />

            <Show when={shown() === "usage"}>
              <UsageWorkbench
                shown
                modelOnly={usageFromModels() !== null}
                onHead={setUsageHead}
                initialScope={initialUsageScope()}
                soloLocal={soloLocal()}
                administers={administers()}
                multiMember={multiMember()}
                account={core.account()}
                computeSupported={computerComputeSupported(computers.computersCapability())}
                isLocalDeployment={localDeployment()}
                billingUrl={consoleUrl(core.deployment(), "billing")}
                busy={core.busy()}
                usagePeriod={usage.usagePeriod()}
                myUsageKind={usage.myUsageKind()}
                myUsage={usage.myUsage()}
                myUsageStatus={usage.myUsageStatus()}
                onRefreshMyUsage={async (period, kind) => {
                  // Forward only the arguments the caller named, so a plain
                  // retry keeps using the current period and the action's own
                  // spy-visible call shape stays one call per choice.
                  if (period === undefined && kind === undefined) {
                    await usage.onRefreshMyUsage?.();
                  } else if (kind === undefined) {
                    await usage.onRefreshMyUsage?.(period);
                  } else {
                    await usage.onRefreshMyUsage?.(period, kind);
                  }
                }}
                onOpenPersonalModels={
                  personalModelsAvailable(core.providers(), allowPersonal(), memberCount())
                    ? () => openSectionFromSubpage("personal-models")
                    : undefined
                }
                spaceUsagePeriod={usage.spaceUsagePeriod()}
                spaceUsage={usage.spaceUsage()}
                spaceUsageStatus={usage.spaceUsageStatus()}
                spaceQuota={usage.spaceQuota()}
                spaceQuotaStatus={usage.spaceQuotaStatus()}
                onRefreshSpaceUsage={async (period) => {
                  if (period === undefined) await usage.onRefreshSpaceUsage?.();
                  else await usage.onRefreshSpaceUsage?.(period);
                }}
                onRefreshSpaceQuota={async () => {
                  await usage.onRefreshSpaceQuota?.();
                }}
                onSetSpaceQuotaDefault={async (limit) =>
                  (await usage.onSetSpaceQuotaDefault?.(limit)) ?? false
                }
                onSetSpaceQuotaMember={async (userId, mode, limit) =>
                  (await usage.onSetSpaceQuotaMember?.(userId, mode, limit)) ?? false
                }
                onOpenModels={() => openSectionFromSubpage("models")}
                modelPrice={modelPrice}
              />
              <Show when={selectedPrice()}>
                {(source) => (
                  <ModelConfigDialog
                    priceOnly
                    model={source().model}
                    vendor={source().provider.vendor}
                    providerName={modelProviderSource(
                      source().model,
                      core.models(),
                      core.providers(),
                      models.vendors(),
                    )}
                    protocol={source().provider.protocol}
                    busy={core.busy()}
                    failure={core.error()}
                    onClose={() => setEditingPrice(null)}
                    onSet={usage.onSet}
                    onReset={usage.onResetModel}
                  />
                )}
              </Show>
            </Show>

            <Show when={shown() === "models" || (shown() === "usage" && usageFromModels())}>
              <div hidden={shown() !== "models"}>
                <ModelWorkbench
                  allowPersonalProviders={allowPersonal()}
                  memberCount={memberCount()}
                  initialScope={
                    (usageFromModels() ?? addressedSection()) === "personal-models"
                      ? "personal"
                      : undefined
                  }
                  lastProviderDefault={models.lastProviderDefault()}
                  lastProviderId={models.lastProviderId()}
                  failure={core.error()}
                  state={sections.models}
                  providers={core.providers()}
                  models={core.models()}
                  catalogLoadStatus={models.catalogLoadStatus()}
                  providersStatus={models.providersStatus()}
                  deploymentCredit={models.deploymentCredit()}
                  defaultThinking={models.defaultThinking()}
                  vendors={models.vendors()}
                  catalog={models.catalog()}
                  commands={props.commands}
                  admin={core.account().is_admin}
                  busy={core.busy()}
                  policiesStatus={models.policiesStatus()}
                  policiesLoaded={models.spaceSettingsLoaded()}
                  onAllowPersonalProviders={models.onAllowPersonalProviders}
                  onRefreshPolicies={models.onRefreshPolicies}
                  onConnect={models.onConnect}
                  onProvider={models.onProvider}
                  onProviderEdit={models.onProviderEdit}
                  onRefresh={models.onRefresh}
                  onTest={models.onProviderTest}
                  onTestProvider={models.onProviderTestDraft}
                  onRefreshCatalog={models.onRefreshCatalog}
                  onRefreshProviders={models.onRefreshProviders}
                  onRemove={models.onRemove}
                  onDefault={models.onDefault}
                  onSet={models.onSet}
                  onReset={models.onResetModel}
                  onSearchCatalog={models.onSearchCatalog}
                  onPreviewProvider={models.onPreviewProvider}
                  onCatalog={models.onCatalog}
                  onNote={noteFor("models")}
                />
              </div>
            </Show>

            <Show when={shown() === "computers"}>
              <ComputersWorkbench
                state={sections.computers}
                shown
                administers={administers()}
                hasSpaceComputers={hasSpaceComputers()}
                computersHead={computersHead()}
                initialScope={initialComputerScope()}
                spaceComputersState={sections.spaceComputers}
                adminComputers={computers.adminComputers()}
                adminComputersStatus={computers.adminComputersStatus()}
                onRefreshAdminComputers={computers.onRefreshAdminComputers}
                onSetDesktopQuotas={computers.onSetDesktopQuotas}
                onStopAdminComputer={computers.onStopAdminComputer}
                soloLocal={soloLocal()}
                localAppControlEnabled={preferences
                  .labs()
                  .some((lab) => lab.key === "local_app_control" && lab.enabled)}
                account={core.account()}
                mobile={props.mobile}
                onHead={setComputersHead}
                spaceName={core.deployment()?.space_name ?? null}
                externalOrigin={core.deployment()?.external_origin}
                deployment={core.deployment()}
                computers={core.computers()}
                bots={core.bots()}
                computersCapability={computers.computersCapability()}
                isLocalDeployment={localDeployment()}
                publicHostsOnly={publicSshOnly()}
                status={computers.computersStatus()}
                onRefresh={computers.onRefreshComputers}
                busy={core.busy()}
                onCreate={computers.onCreate}
                onRename={computers.onRename}
                onOpenDesktop={openDesktopFromSubpage}
                onWake={computers.onWake}
                onStop={computers.onStop}
                onDelete={computers.onDelete}
                onShare={computers.onShare}
                onReset={computers.onReset}
                onSetExecutionPolicy={computers.onSetExecutionPolicy}
                onSetAppForegroundPolicy={computers.onSetAppForegroundPolicy}
                onRevokeAppGrant={computers.onRevokeAppGrant}
                onSetComputerUpdatePolicy={computers.onSetComputerUpdatePolicy}
                onApplyComputerUpdate={computers.onApplyComputerUpdate}
                onReadComputer={computers.onReadComputer}
                onSetWorkspace={computers.onSetWorkspace}
                onSetBackgroundLimit={computers.onSetBackgroundLimit}
                commands={props.commands}
                onGetMcpConfig={computers.onGetMcpConfig}
                onSetMcpConfig={computers.onSetMcpConfig}
                onTestMcp={computers.onTestMcp}
                onSetScreenGeometry={computers.onSetScreenGeometry}
                onRequestPermission={computers.onRequestPermission}
                onRunningProcesses={computers.onRunningProcesses}
                onWatchProcessChanges={computers.onWatchProcessChanges}
                onAdd={computers.onAdd}
                onRevoke={computers.onRevoke}
                onGrantBot={computers.onGrantBot}
                onRevokeBotGrant={computers.onRevokeBotGrant}
                onProbeSsh={computers.onProbeSsh}
                onCreateSsh={computers.onCreateSsh}
                onUpdateSsh={computers.onUpdateSsh}
                onCreatePairToken={computers.onCreatePairToken}
                onStartSshUpgrade={computers.onStartSshUpgrade}
                onSshUpgradeStatus={computers.onSshUpgradeStatus}
                onNote={noteFor("computers")}
              />
            </Show>

            <ChannelsSection
              shown={shown() === "channels"}
              bots={core.bots()}
              onHead={setChannelsHead}
            />

            <Show when={shown() === "vault"}>{props.vaultPanel()}</Show>

            <Show when={shown() === "plugins"}>{props.pluginsPanel?.()}</Show>

            <Show when={shown() === "automations"}>{props.automationsPanel?.()}</Show>

            <MembersSection
              state={sections.members}
              shown={shown() === "members"}
              account={core.account()}
              members={members.members()}
              status={core.usersStatus()}
              canManage={administers() && core.deployment() !== null}
              busy={core.busy()}
              onSetRole={members.onSetRole}
              onTransfer={members.onTransfer}
              onRemoveImpact={members.onRemoveImpact}
              onRemove={members.onRemoveMember}
              onLeaveImpact={members.onLeaveImpact}
              onLeave={members.onLeave}
              onLeaveSpace={members.onLeaveSpace}
              deployment={core.deployment()}
              spaceName={core.deployment()?.space_name ?? null}
              onRenameSpace={members.onRenameSpace}
              memberCount={memberCount()}
              onRefresh={members.onRefreshPeople}
              onNote={noteFor("members")}
              invitationsState={sections.invitations}
              onInvitationHead={setInvitationHead}
              canManageInvitations={managesInvitations()}
              invitations={members.invitations()}
              invitationsStatus={members.invitationsStatus()}
              onRefreshInvitations={members.onRefreshInvitations}
              onInvite={members.onInvite}
              onRevokeInvitation={members.onRevokeInvitation}
            />

            <AccountSection
              surface="local-space"
              soloLocal={soloLocal()}
              hostIdentity={props.hostIdentity}
              onHostIdentityChange={props.onHostIdentityChange}
              lockedOutIfSignedOut={props.lockedOutIfSignedOut}
              state={sections.account}
              shown={shown() === "account"}
              onHead={setAccountHead}
              account={core.account()}
              deployment={core.deployment()}
              users={core.users()}
              sessions={account.sessions()}
              sessionsStatus={account.sessionsStatus()}
              busy={core.busy()}
              error={core.error()}
              onAuthenticatorStart={account.onAuthenticatorStart}
              onAuthenticatorConfirm={account.onAuthenticatorConfirm}
              onAuthenticatorRemove={account.onAuthenticatorRemove}
              onRevokeSession={account.onRevokeSession}
              onRevokeOtherSessions={account.onRevokeOtherSessions}
              onRefreshSessions={account.onRefreshSessions}
              onSignOut={account.onSignOut}
              onSessionExpired={account.onSessionExpired}
              onEnterDeviceCode={account.onEnterDeviceCode}
              autoOpenPhoneConnect={account.autoOpenPhoneConnect()}
              onSignOutEverywhere={account.onSignOutEverywhere}
              onChangePassword={account.onChangePassword}
              onNote={noteFor("account")}
              onOpenChannels={
                props.channelsEnabled ? () => openSectionFromSubpage("channels") : undefined
              }
            />
          </SettingsPane>
        </Show>
      </div>

      {/* One discard question for every leave path out of Permissions. The
          confirmation owns Escape and a phone Back step of its own, so it
          never closes the dialog behind it. */}
      <Show when={discardOpen()}>
        <ConfirmDialog
          title={
            approvals.ruleDirty()
              ? t("settings.approvals.tools.discardTitle")
              : t("settings.approvals.unsaved.title")
          }
          message={t("settings.approvals.unsaved.message")}
          cancelLabel={t("settings.approvals.unsaved.stay")}
          confirmLabel={t("settings.approvals.unsaved.discard")}
          closeLabel={t("settings.approvals.unsaved.stay")}
          tone="danger"
          onCancel={keepEditing}
          onConfirm={discardAndLeave}
        />
      </Show>
    </DialogShell>
  );
}
