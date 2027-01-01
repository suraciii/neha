// Scoped domain ports and context for the Settings dialog.
//
// `SettingsPage` populates these domain slices directly from its live
// `SettingsState` store and `createSettings()` controller, eliminating manual
// per-field getter forwarding. Direct `<SettingsDialog state=... actions=... />`
// callers (including existing unit suites) adapt cleanly through
// `createLegacySettingsPorts`.
import type { JSX } from "@solidjs/web";
import { type Accessor, createContext, useContext } from "solid-js";
import type {
  Account,
  ApprovalExceptionView,
  ApprovalMode,
  Bot,
  CatalogStatus,
  CatalogVendor,
  Commands,
  Computer,
  DeploymentConfig,
  EffectiveReviewModel,
  InFlightMode,
  LabFlagView,
  Model,
  Provider,
  QuotaStatusResult,
  Rule,
  Session,
  SpaceInvitation,
  SpaceLimitsView,
  SpaceMember,
  SpaceQuotaGetResult,
  ThinkingLevel,
  UsagePeriod,
  UsageSummaryResult,
  User,
} from "@/shared/api";
import { watchProcessChanges } from "@/shared/lib/computers";
import { messageFor } from "@/shared/lib/errors";
import type { LabCopyEntry } from "@/shared/lib/flags";
import type { UsageKind } from "@/shared/lib/usage";
import type { createSettings } from "../model/settings";
import type {
  AdminComputer,
  DesktopCapability,
  SessionsStatus,
  SettingsReadStatus,
  SettingsState,
} from "../model/store";
import type { SettingsDialogActions, SettingsDialogState } from "./SettingsDialog";
import type { LabsFlagsStatus } from "./settings/LabsGroup";

export type SettingsModelController = ReturnType<typeof createSettings>;

export interface SettingsCorePort {
  deployment: () => DeploymentConfig | null;
  account: () => Account;
  providers: () => Provider[];
  models: () => Model[];
  computers: () => Computer[];
  bots: () => Bot[];
  users: () => User[];
  usersStatus: () => SettingsReadStatus;
  knownMemberCount: () => number | undefined;
  busy: () => boolean;
  error: () => string | null;
}

export interface SettingsPreferencesPort {
  inFlightMode: () => InFlightMode;
  spaceLimits: () => SpaceLimitsView | null;
  labs: () => LabFlagView[];
  flagsStatus: () => LabsFlagsStatus;
  labCopy: () => Readonly<Record<string, LabCopyEntry>> | undefined;
  spaceMuted: () => boolean;
  onInFlightMode: SettingsDialogActions["onInFlightMode"];
  onSetSpaceLimits: SettingsDialogActions["onSetSpaceLimits"];
  readonly onSetLab: SettingsDialogActions["onSetLab"];
  readonly onRetryFlags: SettingsDialogActions["onRetryFlags"];
  readonly onSpaceMuted: SettingsDialogActions["onSpaceMuted"];
  readonly onRenameSpace: SettingsDialogActions["onRenameSpace"];
}

export interface SettingsApprovalsPort {
  approvalMode: () => ApprovalMode;
  autoReviewAvailable: () => boolean | null;
  reviewModelConfigured: () => string | null;
  reviewModelEffective: () => EffectiveReviewModel | null;
  approvalExceptions: () => ApprovalExceptionView[];
  rules: () => Rule[];
  rulesStatus: () => SettingsReadStatus;
  onApprovalMode: SettingsDialogActions["onApprovalMode"];
  onReviewModel: SettingsDialogActions["onReviewModel"];
  onAddException: SettingsDialogActions["onAddException"];
  onRemoveException: SettingsDialogActions["onRemoveException"];
  onToggleException: SettingsDialogActions["onToggleException"];
  onAddRule: SettingsDialogActions["onAddRule"];
  onRefreshRules: SettingsDialogActions["onRefreshRules"];
  onRemoveRules: SettingsDialogActions["onRemoveRules"];
  onSetExecutionPolicy: SettingsDialogActions["onSetExecutionPolicy"];
}

export interface SettingsUsagePort {
  usagePeriod: () => UsagePeriod;
  myUsageKind: () => UsageKind;
  myUsage: () => UsageSummaryResult | null;
  myUsageStatus: () => SettingsReadStatus;
  spaceUsagePeriod: () => UsagePeriod;
  spaceUsage: () => UsageSummaryResult | null;
  spaceUsageStatus: () => SettingsReadStatus;
  spaceQuota: () => SpaceQuotaGetResult | null;
  spaceQuotaStatus: () => SettingsReadStatus;
  onRefreshMyUsage: SettingsDialogActions["onRefreshMyUsage"];
  onRefreshSpaceUsage: SettingsDialogActions["onRefreshSpaceUsage"];
  onRefreshSpaceQuota: SettingsDialogActions["onRefreshSpaceQuota"];
  onSetSpaceQuotaDefault: SettingsDialogActions["onSetSpaceQuotaDefault"];
  onSetSpaceQuotaMember: SettingsDialogActions["onSetSpaceQuotaMember"];
  onSet: SettingsDialogActions["onSet"];
  onResetModel: SettingsDialogActions["onResetModel"];
}

export interface SettingsModelsPort {
  vendors: () => CatalogVendor[];
  catalog: () => CatalogStatus | null;
  catalogLoadStatus: () => SettingsReadStatus;
  providersStatus: () => SettingsReadStatus;
  policiesStatus: () => SettingsReadStatus;
  spaceSettingsLoaded: () => boolean;
  allowPersonalProviders: () => boolean | undefined;
  defaultThinking: () => ThinkingLevel | null | undefined;
  lastProviderDefault: () => string | null | undefined;
  lastProviderId: () => string | null | undefined;
  deploymentCredit: () => QuotaStatusResult["deployment_credit"] | null;
  onAllowPersonalProviders: SettingsDialogActions["onAllowPersonalProviders"];
  onRefreshPolicies: SettingsDialogActions["onRefreshPolicies"];
  onConnect: SettingsDialogActions["onConnect"];
  onProvider: SettingsDialogActions["onProvider"];
  onProviderEdit: SettingsDialogActions["onProviderEdit"];
  onRefresh: SettingsDialogActions["onRefresh"];
  onProviderTest: SettingsDialogActions["onProviderTest"];
  onProviderTestDraft: SettingsDialogActions["onProviderTestDraft"];
  onRefreshCatalog: SettingsDialogActions["onRefreshCatalog"];
  onRefreshProviders: SettingsDialogActions["onRefreshProviders"];
  onRemove: SettingsDialogActions["onRemove"];
  onDefault: SettingsDialogActions["onDefault"];
  onSet: SettingsDialogActions["onSet"];
  onResetModel: SettingsDialogActions["onResetModel"];
  onSearchCatalog: SettingsDialogActions["onSearchCatalog"];
  onPreviewProvider: SettingsDialogActions["onPreviewProvider"];
  onCatalog: SettingsDialogActions["onCatalog"];
}

export interface SettingsComputersPort {
  computersCapability: () => DesktopCapability;
  adminComputers: () => AdminComputer[];
  computersStatus: () => SettingsReadStatus;
  adminComputersStatus: () => SettingsReadStatus;
  onRefreshComputers: SettingsDialogActions["onRefreshComputers"];
  onRefreshAdminComputers: SettingsDialogActions["onRefreshAdminComputers"];
  onSetDesktopQuotas: SettingsDialogActions["onSetDesktopQuotas"];
  onStopAdminComputer: SettingsDialogActions["onStopAdminComputer"];
  onCreate: SettingsDialogActions["onCreate"];
  onRename: SettingsDialogActions["onRename"];
  readonly onOpenDesktop: SettingsDialogActions["onOpenDesktop"];
  onWake: SettingsDialogActions["onWake"];
  onStop: SettingsDialogActions["onStop"];
  onDelete: SettingsDialogActions["onDelete"];
  onShare: SettingsDialogActions["onShare"];
  onReset: SettingsDialogActions["onReset"];
  onSetExecutionPolicy: SettingsDialogActions["onSetExecutionPolicy"];
  onSetAppForegroundPolicy: SettingsDialogActions["onSetAppForegroundPolicy"];
  onRevokeAppGrant: SettingsDialogActions["onRevokeAppGrant"];
  onSetComputerUpdatePolicy: SettingsDialogActions["onSetComputerUpdatePolicy"];
  onApplyComputerUpdate: SettingsDialogActions["onApplyComputerUpdate"];
  onReadComputer: SettingsDialogActions["onReadComputer"];
  onSetWorkspace: SettingsDialogActions["onSetWorkspace"];
  onSetBackgroundLimit: SettingsDialogActions["onSetBackgroundLimit"];
  onGetMcpConfig: SettingsDialogActions["onGetMcpConfig"];
  onSetMcpConfig: SettingsDialogActions["onSetMcpConfig"];
  onTestMcp: SettingsDialogActions["onTestMcp"];
  onSetScreenGeometry: SettingsDialogActions["onSetScreenGeometry"];
  onRequestPermission: SettingsDialogActions["onRequestPermission"];
  onRunningProcesses: SettingsDialogActions["onRunningProcesses"];
  onWatchProcessChanges: SettingsDialogActions["onWatchProcessChanges"];
  onAdd: SettingsDialogActions["onAdd"];
  onRevoke: SettingsDialogActions["onRevoke"];
  onGrantBot: SettingsDialogActions["onGrantBot"];
  onRevokeBotGrant: SettingsDialogActions["onRevokeBotGrant"];
  onProbeSsh: SettingsDialogActions["onProbeSsh"];
  onCreateSsh: SettingsDialogActions["onCreateSsh"];
  onUpdateSsh: SettingsDialogActions["onUpdateSsh"];
  onCreatePairToken: SettingsDialogActions["onCreatePairToken"];
  onStartSshUpgrade: SettingsDialogActions["onStartSshUpgrade"];
  onSshUpgradeStatus: SettingsDialogActions["onSshUpgradeStatus"];
}

export interface SettingsMembersPort {
  members: () => SpaceMember[];
  invitations: () => SpaceInvitation[];
  invitationsStatus: () => SettingsReadStatus;
  onSetRole: SettingsDialogActions["onSetRole"];
  onTransfer: SettingsDialogActions["onTransfer"];
  onRemoveImpact: SettingsDialogActions["onRemoveImpact"];
  onRemoveMember: SettingsDialogActions["onRemoveMember"];
  onLeaveImpact: SettingsDialogActions["onLeaveImpact"];
  onLeave: SettingsDialogActions["onLeave"];
  readonly onLeaveSpace: SettingsDialogActions["onLeaveSpace"];
  readonly onRenameSpace: SettingsDialogActions["onRenameSpace"];
  onRefreshPeople: SettingsDialogActions["onRefreshPeople"];
  onRefreshInvitations: SettingsDialogActions["onRefreshInvitations"];
  onInvite: SettingsDialogActions["onInvite"];
  onRevokeInvitation: SettingsDialogActions["onRevokeInvitation"];
}

export interface SettingsAccountPort {
  sessions: () => Session[];
  sessionsStatus: () => SessionsStatus;
  autoOpenPhoneConnect: () => boolean;
  onAuthenticatorStart: SettingsDialogActions["onAuthenticatorStart"];
  onAuthenticatorConfirm: SettingsDialogActions["onAuthenticatorConfirm"];
  onAuthenticatorRemove: SettingsDialogActions["onAuthenticatorRemove"];
  onRevokeSession: SettingsDialogActions["onRevokeSession"];
  onRevokeOtherSessions: SettingsDialogActions["onRevokeOtherSessions"];
  onRefreshSessions: SettingsDialogActions["onRefreshSessions"];
  readonly onSignOut: SettingsDialogActions["onSignOut"];
  readonly onSessionExpired: SettingsDialogActions["onSessionExpired"];
  readonly onEnterDeviceCode: SettingsDialogActions["onEnterDeviceCode"];
  readonly onSignOutEverywhere: SettingsDialogActions["onSignOutEverywhere"];
  onChangePassword: SettingsDialogActions["onChangePassword"];
}

export interface SettingsShellPort {
  readonly onClose: SettingsDialogActions["onClose"];
  readonly requestAccountFocus: SettingsDialogActions["requestAccountFocus"];
}

export interface SettingsDialogPorts {
  core: SettingsCorePort;
  preferences: SettingsPreferencesPort;
  approvals: SettingsApprovalsPort;
  usage: SettingsUsagePort;
  models: SettingsModelsPort;
  computers: SettingsComputersPort;
  members: SettingsMembersPort;
  account: SettingsAccountPort;
  shell: SettingsShellPort;
}

const SettingsPortsContext = createContext<SettingsDialogPorts | undefined>(undefined);

export function SettingsPortsProvider(props: {
  value: SettingsDialogPorts;
  children: JSX.Element;
}) {
  return <SettingsPortsContext value={props.value}>{props.children}</SettingsPortsContext>;
}

export function useSettingsPorts(): SettingsDialogPorts {
  const value = useContext(SettingsPortsContext);
  if (value === undefined) {
    throw new Error("useSettingsPorts must be used inside a SettingsPortsProvider");
  }
  return value;
}

export interface SettingsPagePortsSource {
  commands: Commands;
  state: SettingsState;
  account: Accessor<Account>;
  chat: { computers: Computer[]; bots: Bot[]; users?: User[] };
  shell: { providers: Provider[]; models: Model[] };
  autoOpenPhoneConnect?: Accessor<boolean>;
  spaceMuted: boolean;
  labs?: LabFlagView[];
  flagsStatus?: LabsFlagsStatus;
  onSpaceMuted: (muted: boolean) => Promise<boolean>;
  onClose: () => void;
  requestAccountFocus: () => void;
  onOpenDesktop: (bot: string) => void;
  onSessionExpired: () => void;
  onLeaveSpace: (outcome: "left" | "cleanup_pending") => void;
  onEnterDeviceCode: () => void;
  signOut: () => void;
  signOutEverywhere: () => Promise<boolean>;
  onSetLab?: (key: string, enabled: boolean | null) => Promise<boolean>;
  onRetryFlags?: () => Promise<void>;
}

/**
 * Builds grouped Settings domain ports directly from `SettingsPage`'s live
 * reactive store and `createSettings()` controller, without flattening or
 * copying getters per field.
 */
export function createSettingsPagePorts(
  source: Omit<SettingsPagePortsSource, "account">,
  account: Accessor<Account>,
  settings: SettingsModelController,
): SettingsDialogPorts {
  const { commands, state } = source;
  return {
    core: {
      deployment: () => state.deployment,
      account: () => account(),
      providers: () => source.shell.providers,
      models: () => source.shell.models,
      computers: () => source.chat.computers,
      bots: () => source.chat.bots,
      users: () => state.users,
      usersStatus: () => state.usersStatus,
      knownMemberCount: () => source.chat.users?.length,
      busy: () => state.managing,
      error: () => (state.manageError ? messageFor(state.manageError) : null),
    },
    preferences: {
      inFlightMode: () => state.inFlightMode,
      spaceLimits: () => state.spaceLimits,
      labs: () => source.labs ?? [],
      flagsStatus: () => source.flagsStatus ?? "ready",
      labCopy: () => undefined,
      spaceMuted: () => source.spaceMuted,
      onInFlightMode: settings.setInFlightMode,
      onSetSpaceLimits: settings.setSpaceLimits,
      get onSetLab() {
        return source.onSetLab;
      },
      get onRetryFlags() {
        return source.onRetryFlags;
      },
      get onSpaceMuted() {
        return source.onSpaceMuted;
      },
      onRenameSpace: settings.renameSpace,
    },
    approvals: {
      approvalMode: () => state.approvalMode,
      autoReviewAvailable: () => state.autoReviewAvailable,
      reviewModelConfigured: () => state.reviewModelConfigured,
      reviewModelEffective: () => state.reviewModelEffective,
      approvalExceptions: () => state.approvalExceptions,
      rules: () => state.rules,
      rulesStatus: () => state.rulesStatus,
      onApprovalMode: settings.setApprovalMode,
      onReviewModel: settings.setReviewModel,
      onAddException: settings.addException,
      onRemoveException: settings.removeException,
      onToggleException: settings.toggleException,
      onAddRule: settings.addRule,
      onRefreshRules: settings.refreshRules,
      onRemoveRules: settings.removeRules,
      onSetExecutionPolicy: settings.setComputerExecutionPolicy,
    },
    usage: {
      usagePeriod: () => state.usagePeriod,
      myUsageKind: () => state.myUsageKind,
      myUsage: () => state.myUsage,
      myUsageStatus: () => state.myUsageStatus,
      spaceUsagePeriod: () => state.spaceUsagePeriod,
      spaceUsage: () => state.spaceUsage,
      spaceUsageStatus: () => state.spaceUsageStatus,
      spaceQuota: () => state.spaceQuota,
      spaceQuotaStatus: () => state.spaceQuotaStatus,
      onRefreshMyUsage: settings.refreshMyUsage,
      onRefreshSpaceUsage: settings.refreshSpaceUsage,
      onRefreshSpaceQuota: settings.refreshSpaceQuota,
      onSetSpaceQuotaDefault: settings.setSpaceQuotaDefault,
      onSetSpaceQuotaMember: settings.setSpaceQuotaMember,
      onSet: settings.setModelOverrides,
      onResetModel: settings.resetModelFields,
    },
    models: {
      vendors: () => state.vendors,
      catalog: () => state.catalog,
      catalogLoadStatus: () => state.catalogLoadStatus,
      providersStatus: () => state.providersStatus,
      policiesStatus: () => state.policiesStatus,
      spaceSettingsLoaded: () => state.spaceSettingsLoaded,
      allowPersonalProviders: () => state.allowPersonalProviders,
      defaultThinking: () => state.defaultThinking,
      lastProviderDefault: () => state.lastProviderDefault,
      lastProviderId: () => state.lastProviderId,
      deploymentCredit: () => state.quotaStatus?.deployment_credit ?? null,
      onAllowPersonalProviders: settings.setAllowPersonalProviders,
      onRefreshPolicies: async () => {
        await settings.refreshPolicies();
      },
      onConnect: settings.connectVendor,
      onProvider: settings.connectProvider,
      onProviderEdit: settings.editProvider,
      onRefresh: settings.refreshProviderModels,
      onProviderTest: settings.testProvider,
      onProviderTestDraft: settings.testProviderDraft,
      onRefreshCatalog: async () => {
        await settings.refreshCatalogRead();
      },
      onRefreshProviders: settings.refreshProviders,
      onRemove: settings.removeProvider,
      onDefault: settings.makeDefaultModel,
      onSet: settings.setModelOverrides,
      onResetModel: settings.resetModelFields,
      onSearchCatalog: settings.searchCatalog,
      onPreviewProvider: settings.previewProvider,
      onCatalog: settings.refreshCatalog,
    },
    computers: {
      computersCapability: () => state.computersCapability,
      adminComputers: () => state.adminComputers,
      computersStatus: () => state.computersStatus,
      adminComputersStatus: () => state.adminComputersStatus,
      onRefreshComputers: settings.refreshComputers,
      onRefreshAdminComputers: settings.refreshAdminComputers,
      onSetDesktopQuotas: settings.setDesktopQuotas,
      onStopAdminComputer: settings.stopAdminComputer,
      onCreate: settings.createComputer,
      onRename: settings.renameComputer,
      get onOpenDesktop() {
        return source.onOpenDesktop;
      },
      onWake: settings.wakeComputer,
      onStop: settings.stopComputer,
      onDelete: settings.deleteComputer,
      onShare: settings.shareComputer,
      onReset: settings.resetComputer,
      onSetExecutionPolicy: settings.setComputerExecutionPolicy,
      onSetAppForegroundPolicy: settings.setComputerAppForegroundPolicy,
      onRevokeAppGrant: settings.revokeComputerAppGrant,
      onSetComputerUpdatePolicy: settings.setComputerUpdatePolicy,
      onApplyComputerUpdate: settings.applyComputerUpdate,
      onReadComputer: settings.readComputer,
      onSetWorkspace: settings.setComputerWorkspace,
      onSetBackgroundLimit: settings.setComputerBackgroundLimit,
      onGetMcpConfig: settings.getComputerMcpConfig,
      onSetMcpConfig: settings.setComputerMcpConfig,
      onTestMcp: settings.testComputerMcp,
      onSetScreenGeometry: settings.setComputerScreenGeometry,
      onRequestPermission: settings.requestComputerPermission,
      // The stop and reset confirmations name the background processes that end
      // with the machine. A failed read answers null, so the confirmation never
      // promises a count it could not see.
      onRunningProcesses: async (computer: string) => {
        try {
          const answer = await commands.command("background_process_list", { computer });
          const sessions = Array.isArray(answer.sessions) ? answer.sessions : [];
          return sessions.filter((session) => session.status === "running").length;
        } catch {
          return null;
        }
      },
      onWatchProcessChanges: (listener) => watchProcessChanges(commands, listener),
      onAdd: settings.addComputer,
      onRevoke: settings.revokeComputer,
      onGrantBot: settings.grantBot,
      onRevokeBotGrant: settings.revokeBotGrant,
      onProbeSsh: settings.probeSshComputer,
      onCreateSsh: settings.createSshComputer,
      onUpdateSsh: settings.updateSshComputer,
      onCreatePairToken: settings.createComputerPairToken,
      onStartSshUpgrade: settings.startSshUpgrade,
      onSshUpgradeStatus: settings.readSshUpgrade,
    },
    members: {
      members: () => state.members,
      invitations: () => state.invitations,
      invitationsStatus: () => state.invitationsStatus,
      onSetRole: settings.setUserRole,
      onTransfer: settings.transferSpace,
      onRemoveImpact: settings.memberRemoveImpact,
      onRemoveMember: settings.removeMember,
      onLeaveImpact: settings.leaveImpact,
      onLeave: settings.leaveSpace,
      get onLeaveSpace() {
        return source.onLeaveSpace;
      },
      onRenameSpace: settings.renameSpace,
      onRefreshPeople: settings.refreshUsers,
      onRefreshInvitations: settings.refreshInvitations,
      onInvite: settings.createInvitation,
      onRevokeInvitation: settings.revokeInvitation,
    },
    account: {
      sessions: () => state.sessions,
      sessionsStatus: () => state.sessionsStatus,
      autoOpenPhoneConnect: () => source.autoOpenPhoneConnect?.() ?? false,
      onAuthenticatorStart: settings.startAuthenticator,
      onAuthenticatorConfirm: settings.confirmAuthenticator,
      onAuthenticatorRemove: settings.removeAuthenticator,
      onRevokeSession: settings.revokeSession,
      onRevokeOtherSessions: settings.revokeOtherSessions,
      onRefreshSessions: settings.refreshSessions,
      get onSignOut() {
        return source.signOut;
      },
      get onSessionExpired() {
        return source.onSessionExpired;
      },
      get onEnterDeviceCode() {
        return source.onEnterDeviceCode;
      },
      get onSignOutEverywhere() {
        return source.signOutEverywhere;
      },
      onChangePassword: settings.changePassword,
    },
    shell: {
      get onClose() {
        return source.onClose;
      },
      get requestAccountFocus() {
        return source.requestAccountFocus;
      },
    },
  };
}

/**
 * Adapts flat `SettingsDialogState` + `SettingsDialogActions` props into
 * grouped `SettingsDialogPorts` for callers that mount `SettingsDialog`
 * directly without `SettingsPage`.
 */
export function createLegacySettingsPorts(
  state: Accessor<SettingsDialogState>,
  actions: Accessor<SettingsDialogActions>,
): SettingsDialogPorts {
  return {
    core: {
      deployment: () => state().deployment,
      account: () => state().account,
      providers: () => state().providers,
      models: () => state().models,
      computers: () => state().computers,
      bots: () => state().bots,
      users: () => state().users,
      usersStatus: () => state().usersStatus,
      knownMemberCount: () => state().knownMemberCount,
      busy: () => state().busy,
      error: () => state().error,
    },
    preferences: {
      inFlightMode: () => state().inFlightMode,
      spaceLimits: () => state().spaceLimits,
      labs: () => state().labs ?? [],
      flagsStatus: () => state().flagsStatus ?? "ready",
      labCopy: () => state().labCopy,
      spaceMuted: () => state().spaceMuted,
      get onInFlightMode() {
        return actions().onInFlightMode;
      },
      get onSetSpaceLimits() {
        return actions().onSetSpaceLimits;
      },
      get onSetLab() {
        return actions().onSetLab;
      },
      get onRetryFlags() {
        return actions().onRetryFlags;
      },
      get onSpaceMuted() {
        return actions().onSpaceMuted;
      },
      get onRenameSpace() {
        return actions().onRenameSpace;
      },
    },
    approvals: {
      approvalMode: () => state().approvalMode,
      autoReviewAvailable: () => state().autoReviewAvailable,
      reviewModelConfigured: () => state().reviewModelConfigured,
      reviewModelEffective: () => state().reviewModelEffective,
      approvalExceptions: () => state().approvalExceptions,
      rules: () => state().rules,
      rulesStatus: () => state().rulesStatus,
      get onApprovalMode() {
        return actions().onApprovalMode;
      },
      get onReviewModel() {
        return actions().onReviewModel;
      },
      get onAddException() {
        return actions().onAddException;
      },
      get onRemoveException() {
        return actions().onRemoveException;
      },
      get onToggleException() {
        return actions().onToggleException;
      },
      get onAddRule() {
        return actions().onAddRule;
      },
      get onRefreshRules() {
        return actions().onRefreshRules;
      },
      get onRemoveRules() {
        return actions().onRemoveRules;
      },
      get onSetExecutionPolicy() {
        return actions().onSetExecutionPolicy;
      },
    },
    usage: {
      usagePeriod: () => state().usagePeriod ?? "month",
      myUsageKind: () => state().myUsageKind ?? "all",
      myUsage: () => state().myUsage ?? null,
      myUsageStatus: () => state().myUsageStatus ?? "idle",
      spaceUsagePeriod: () => state().spaceUsagePeriod ?? "month",
      spaceUsage: () => state().spaceUsage ?? null,
      spaceUsageStatus: () => state().spaceUsageStatus ?? "idle",
      spaceQuota: () => state().spaceQuota ?? null,
      spaceQuotaStatus: () => state().spaceQuotaStatus ?? "idle",
      get onRefreshMyUsage() {
        return actions().onRefreshMyUsage;
      },
      get onRefreshSpaceUsage() {
        return actions().onRefreshSpaceUsage;
      },
      get onRefreshSpaceQuota() {
        return actions().onRefreshSpaceQuota;
      },
      get onSetSpaceQuotaDefault() {
        return actions().onSetSpaceQuotaDefault;
      },
      get onSetSpaceQuotaMember() {
        return actions().onSetSpaceQuotaMember;
      },
      get onSet() {
        return actions().onSet;
      },
      get onResetModel() {
        return actions().onResetModel;
      },
    },
    models: {
      vendors: () => state().vendors,
      catalog: () => state().catalog,
      catalogLoadStatus: () => state().catalogLoadStatus,
      providersStatus: () => state().providersStatus,
      policiesStatus: () => state().policiesStatus,
      spaceSettingsLoaded: () => state().spaceSettingsLoaded,
      allowPersonalProviders: () => state().allowPersonalProviders,
      defaultThinking: () => state().defaultThinking,
      lastProviderDefault: () => state().lastProviderDefault,
      lastProviderId: () => state().lastProviderId,
      deploymentCredit: () => state().quotaStatus?.deployment_credit ?? null,
      get onAllowPersonalProviders() {
        return actions().onAllowPersonalProviders;
      },
      get onRefreshPolicies() {
        return actions().onRefreshPolicies;
      },
      get onConnect() {
        return actions().onConnect;
      },
      get onProvider() {
        return actions().onProvider;
      },
      get onProviderEdit() {
        return actions().onProviderEdit;
      },
      get onRefresh() {
        return actions().onRefresh;
      },
      get onProviderTest() {
        return actions().onProviderTest;
      },
      get onProviderTestDraft() {
        return actions().onProviderTestDraft;
      },
      get onRefreshCatalog() {
        return actions().onRefreshCatalog;
      },
      get onRefreshProviders() {
        return actions().onRefreshProviders;
      },
      get onRemove() {
        return actions().onRemove;
      },
      get onDefault() {
        return actions().onDefault;
      },
      get onSet() {
        return actions().onSet;
      },
      get onResetModel() {
        return actions().onResetModel;
      },
      get onSearchCatalog() {
        return actions().onSearchCatalog;
      },
      get onPreviewProvider() {
        return actions().onPreviewProvider;
      },
      get onCatalog() {
        return actions().onCatalog;
      },
    },
    computers: {
      computersCapability: () => state().computersCapability,
      adminComputers: () => state().adminComputers,
      computersStatus: () => state().computersStatus,
      adminComputersStatus: () => state().adminComputersStatus,
      get onRefreshComputers() {
        return actions().onRefreshComputers;
      },
      get onRefreshAdminComputers() {
        return actions().onRefreshAdminComputers;
      },
      get onSetDesktopQuotas() {
        return actions().onSetDesktopQuotas;
      },
      get onStopAdminComputer() {
        return actions().onStopAdminComputer;
      },
      get onCreate() {
        return actions().onCreate;
      },
      get onRename() {
        return actions().onRename;
      },
      get onOpenDesktop() {
        return actions().onOpenDesktop;
      },
      get onWake() {
        return actions().onWake;
      },
      get onStop() {
        return actions().onStop;
      },
      get onDelete() {
        return actions().onDelete;
      },
      get onShare() {
        return actions().onShare;
      },
      get onReset() {
        return actions().onReset;
      },
      get onSetExecutionPolicy() {
        return actions().onSetExecutionPolicy;
      },
      get onSetAppForegroundPolicy() {
        return actions().onSetAppForegroundPolicy;
      },
      get onRevokeAppGrant() {
        return actions().onRevokeAppGrant;
      },
      get onSetComputerUpdatePolicy() {
        return actions().onSetComputerUpdatePolicy;
      },
      get onApplyComputerUpdate() {
        return actions().onApplyComputerUpdate;
      },
      get onReadComputer() {
        return actions().onReadComputer;
      },
      get onSetWorkspace() {
        return actions().onSetWorkspace;
      },
      get onSetBackgroundLimit() {
        return actions().onSetBackgroundLimit;
      },
      get onGetMcpConfig() {
        return actions().onGetMcpConfig;
      },
      get onSetMcpConfig() {
        return actions().onSetMcpConfig;
      },
      get onTestMcp() {
        return actions().onTestMcp;
      },
      get onSetScreenGeometry() {
        return actions().onSetScreenGeometry;
      },
      get onRequestPermission() {
        return actions().onRequestPermission;
      },
      get onRunningProcesses() {
        return actions().onRunningProcesses;
      },
      get onWatchProcessChanges() {
        return actions().onWatchProcessChanges;
      },
      get onAdd() {
        return actions().onAdd;
      },
      get onRevoke() {
        return actions().onRevoke;
      },
      get onGrantBot() {
        return actions().onGrantBot;
      },
      get onRevokeBotGrant() {
        return actions().onRevokeBotGrant;
      },
      get onProbeSsh() {
        return actions().onProbeSsh;
      },
      get onCreateSsh() {
        return actions().onCreateSsh;
      },
      get onUpdateSsh() {
        return actions().onUpdateSsh;
      },
      get onCreatePairToken() {
        return actions().onCreatePairToken;
      },
      get onStartSshUpgrade() {
        return actions().onStartSshUpgrade;
      },
      get onSshUpgradeStatus() {
        return actions().onSshUpgradeStatus;
      },
    },
    members: {
      members: () => state().members,
      invitations: () => state().invitations,
      invitationsStatus: () => state().invitationsStatus,
      get onSetRole() {
        return actions().onSetRole;
      },
      get onTransfer() {
        return actions().onTransfer;
      },
      get onRemoveImpact() {
        return actions().onRemoveImpact;
      },
      get onRemoveMember() {
        return actions().onRemoveMember;
      },
      get onLeaveImpact() {
        return actions().onLeaveImpact;
      },
      get onLeave() {
        return actions().onLeave;
      },
      get onLeaveSpace() {
        return actions().onLeaveSpace;
      },
      get onRenameSpace() {
        return actions().onRenameSpace;
      },
      get onRefreshPeople() {
        return actions().onRefreshPeople;
      },
      get onRefreshInvitations() {
        return actions().onRefreshInvitations;
      },
      get onInvite() {
        return actions().onInvite;
      },
      get onRevokeInvitation() {
        return actions().onRevokeInvitation;
      },
    },
    account: {
      sessions: () => state().sessions,
      sessionsStatus: () => state().sessionsStatus,
      autoOpenPhoneConnect: () => state().autoOpenPhoneConnect ?? false,
      get onAuthenticatorStart() {
        return actions().onAuthenticatorStart;
      },
      get onAuthenticatorConfirm() {
        return actions().onAuthenticatorConfirm;
      },
      get onAuthenticatorRemove() {
        return actions().onAuthenticatorRemove;
      },
      get onRevokeSession() {
        return actions().onRevokeSession;
      },
      get onRevokeOtherSessions() {
        return actions().onRevokeOtherSessions;
      },
      get onRefreshSessions() {
        return actions().onRefreshSessions;
      },
      get onSignOut() {
        return actions().onSignOut;
      },
      get onSessionExpired() {
        return actions().onSessionExpired;
      },
      get onEnterDeviceCode() {
        return actions().onEnterDeviceCode;
      },
      get onSignOutEverywhere() {
        return actions().onSignOutEverywhere;
      },
      get onChangePassword() {
        return actions().onChangePassword;
      },
    },
    shell: {
      get onClose() {
        return actions().onClose;
      },
      get requestAccountFocus() {
        return actions().requestAccountFocus;
      },
    },
  };
}
