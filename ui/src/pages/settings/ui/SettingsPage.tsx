// The settings page's surface: the Settings dialog, gated by the shell's route,
// with the page's model behind it. The shell keeps the dialog's phone history,
// the focus it gives back, and the session's sign-out paths.
import type { JSX } from "@solidjs/web";
import type { Accessor, StoreSetter } from "solid-js";
import { createMemo, onSettled, Show } from "solid-js";
import type {
  Account,
  ApprovalMode,
  BoardView,
  Bot,
  Commands,
  Computer,
  Group,
  HostMe,
  InFlightMode,
  LabFlagView,
  Model,
  NotificationScope,
  Provider,
  User,
} from "@/shared/api";
import type { DevicePushSettingController, PushSyncCoordinator } from "@/shared/lib/browser";
import { watchProcessChanges } from "@/shared/lib/computers";
import { messageFor } from "@/shared/lib/errors";
import { channelsEnabled } from "@/shared/lib/flags";
import type { SettingsSection } from "../model/route";
import { createSettings } from "../model/settings";
import type { SettingsState, SharedSettingsReads } from "../model/store";
import SettingsDialog, {
  type SettingsDialogActions,
  type SettingsSectionHead,
} from "./SettingsDialog";
import { createDevicePushSetting } from "./settings/DevicePushSetting";
import type { LabsFlagsStatus } from "./settings/LabsGroup";

export interface SettingsPageProps {
  commands: Commands;
  state: SettingsState;
  setState: StoreSetter<SettingsState>;
  account: Accessor<Account>;
  setAccount: (account: Account) => void;
  // The shell's values the dialog lists: the Chat store's Computers, Bots, and
  // Users, and the shell's Providers and Models.
  chat: { computers: Computer[]; bots: Bot[]; users?: User[] };
  shell: { providers: Provider[]; models: Model[] };
  setComputers: (computers: Computer[]) => void;
  readComputers: () => Promise<Computer[] | null>;
  sharedReads?: SharedSettingsReads;
  pushSync?: PushSyncCoordinator;
  devicePush?: DevicePushSettingController;
  setProvidersModels: (providers: Provider[], models: Model[]) => void;
  refreshVault: () => Promise<"ready" | "error" | "superseded">;
  computerEvents: Accessor<number>;
  ruleEvents: Accessor<number>;
  // The route the shell owns: the dialog is open, the section it shows, and
  // the narrow viewport's one-pane mode.
  open: Accessor<boolean>;
  section: Accessor<SettingsSection | null>;
  mobile: Accessor<boolean>;
  onSection: (section: SettingsSection | null) => void;
  onClose: () => void;
  // The route's focus wish for a phone close that walks history itself.
  requestAccountFocus: () => void;
  // The app composes the Vault slice here only while its section is visible.
  vaultPanel: () => JSX.Element;
  // The Vault section names the open page through this head at both widths.
  sectionHead?: () => SettingsSectionHead | null;
  // A shell request that the Account pane open the Connect phone dialog when it
  // shows, from the desktop menu's "Connect phone…" entry.
  autoOpenPhoneConnect?: Accessor<boolean>;
  // Opens one Bot's Chat and Screen from its Desktop row.
  onOpenDesktop: (bot: string) => void;
  onSessionExpired: () => void;
  onLeaveSpace: (outcome: "left" | "cleanup_pending") => void;
  onEnterDeviceCode: () => void;
  signOut: () => void;
  signOutEverywhere: () => Promise<boolean>;
  spaceMuted: boolean;
  onSpaceMuted: (muted: boolean) => Promise<boolean>;
  loadMutes: () => Promise<void>;
  notificationMuted?: (scope: NotificationScope) => boolean;
  notificationBusy?: (scope: NotificationScope) => boolean;
  onNotificationMute?: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  boards?: BoardView[];
  groups?: Group[];
  // The shell's guarded preference reader/writer; the Sending section uses
  // them so its answers obey the same arbitration as the startup read.
  readInFlightMode: () => Promise<void>;
  writeInFlightMode: (mode: InFlightMode) => Promise<void>;
  readApprovalMode: () => Promise<void>;
  writeApprovalMode: (mode: ApprovalMode) => Promise<void>;
  writeReviewModel: (model: string | null) => Promise<void>;
  onSpaceRenamed?: (name: string) => void;
  // The shell's one solo-Local derivation and Member count, so the dialog and
  // its reads never derive a second, conflicting posture from its own state.
  soloLocal: boolean;
  memberCount: number;
  // The Host identity the shell read for the signed-in Account, and the writer
  // that keeps it current after a credential change.
  hostIdentity: HostMe | null;
  onHostIdentityChange: (identity: HostMe | null) => void;
  // Whether signing out this Desktop client would lock the User out.
  lockedOutIfSignedOut: boolean;
  // Experimental feature flags and mutators owned by the shell's record feed.
  labs?: LabFlagView[];
  flagsStatus?: LabsFlagsStatus;
  // Evaluated feature flags for the signed-in Account, so the channel
  // discovery entries follow the same operator switches as the shell.
  featureFlags?: () => Readonly<Record<string, boolean>>;
  onSetLab?: (key: string, enabled: boolean | null) => Promise<boolean>;
  onRetryFlags?: () => Promise<void>;
}

export default function SettingsPage(props: SettingsPageProps) {
  const { commands, setState, open, section, mobile } = props;
  // The shell hands the Account over as a Show accessor, which refuses a read
  // after the signed-in surface unmounts. The settings model keeps reading it
  // in promises that may settle on the way out, so it reads this memo instead:
  // the last known Account stays readable while the dialog tears down.
  const account = createMemo(() => props.account());
  const devicePush = props.devicePush ?? createDevicePushSetting({ sync: props.pushSync });
  onSettled(() => void devicePush.initialise());
  const settings = createSettings({
    commands,
    state: props.state,
    setState,
    account,
    setAccount: props.setAccount,
    computers: () => props.chat.computers,
    setComputers: props.setComputers,
    onComputerRevoked: (id) => {
      props.setComputers(
        props.chat.computers.map((known) =>
          known.id === id ? { ...known, paired: false, online: false } : known,
        ),
      );
    },
    onComputerUpdated: (computer) => {
      props.setComputers(
        props.chat.computers.map((known) => (known.id === computer.id ? computer : known)),
      );
    },
    readComputers: props.readComputers,
    sharedReads: props.sharedReads,
    setProvidersModels: props.setProvidersModels,
    refreshVault: props.refreshVault,
    computerEvents: props.computerEvents,
    ruleEvents: props.ruleEvents,
    loadMutes: props.loadMutes,
    readInFlightMode: props.readInFlightMode,
    writeInFlightMode: props.writeInFlightMode,
    readApprovalMode: props.readApprovalMode,
    writeApprovalMode: props.writeApprovalMode,
    writeReviewModel: props.writeReviewModel,
    onSpaceRenamed: props.onSpaceRenamed,
    open,
    section,
    soloLocal: () => props.soloLocal,
  });

  // The parent callbacks stay live getters; everything the model owns is
  // captured once, so reading one action does not rebuild the whole set.
  const actions: SettingsDialogActions = {
    get onSpaceMuted() {
      return props.onSpaceMuted;
    },
    onInFlightMode: settings.setInFlightMode,
    onApprovalMode: settings.setApprovalMode,
    onReviewModel: settings.setReviewModel,
    onAddException: settings.addException,
    onRemoveException: settings.removeException,
    onToggleException: settings.toggleException,
    onRefreshRules: settings.refreshRules,
    onRemoveRules: settings.removeRules,
    onAddRule: settings.addRule,
    get onClose() {
      return props.onClose;
    },
    get requestAccountFocus() {
      return props.requestAccountFocus;
    },
    onCreate: settings.createComputer,
    onRefreshComputers: settings.refreshComputers,
    onRefreshAdminComputers: settings.refreshAdminComputers,
    onRefreshCatalog: async () => {
      await settings.refreshCatalogRead();
    },
    onRefreshPeople: settings.refreshUsers,
    onRefreshProviders: settings.refreshProviders,
    onRefreshPolicies: async () => {
      await settings.refreshPolicies();
    },
    onRefreshInvitations: settings.refreshInvitations,
    onRename: settings.renameComputer,
    onSetDesktopQuotas: settings.setDesktopQuotas,
    onSetSpaceLimits: settings.setSpaceLimits,
    onStopAdminComputer: settings.stopAdminComputer,
    get onOpenDesktop() {
      return props.onOpenDesktop;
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
    onGetMcpConfig: settings.getComputerMcpConfig,
    onSetMcpConfig: settings.setComputerMcpConfig,
    onTestMcp: settings.testComputerMcp,
    onRequestPermission: settings.requestComputerPermission,
    onSetScreenGeometry: settings.setComputerScreenGeometry,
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
    onConnect: settings.connectVendor,
    onProvider: settings.connectProvider,
    onProviderTest: settings.testProvider,
    onProviderTestDraft: settings.testProviderDraft,
    onProviderEdit: settings.editProvider,
    onRemove: settings.removeProvider,
    onRefresh: settings.refreshProviderModels,
    onDefault: settings.makeDefaultModel,
    onSet: settings.setModelOverrides,
    onResetModel: settings.resetModelFields,
    onSearchCatalog: settings.searchCatalog,
    onPreviewProvider: settings.previewProvider,
    onCatalog: settings.refreshCatalog,
    onInvite: settings.createInvitation,
    onRevokeInvitation: settings.revokeInvitation,
    onSetRole: settings.setUserRole,
    onTransfer: settings.transferSpace,
    onRenameSpace: settings.renameSpace,
    onAllowPersonalProviders: settings.setAllowPersonalProviders,
    onRefreshMyUsage: settings.refreshMyUsage,
    onRefreshSpaceUsage: settings.refreshSpaceUsage,
    onRefreshSpaceQuota: settings.refreshSpaceQuota,
    onSetSpaceQuotaDefault: settings.setSpaceQuotaDefault,
    onSetSpaceQuotaMember: settings.setSpaceQuotaMember,
    onAuthenticatorStart: settings.startAuthenticator,
    onAuthenticatorConfirm: settings.confirmAuthenticator,
    onAuthenticatorRemove: settings.removeAuthenticator,
    onRemoveImpact: settings.memberRemoveImpact,
    onRemoveMember: settings.removeMember,
    onLeaveImpact: settings.leaveImpact,
    onLeave: settings.leaveSpace,
    onLeaveSpace: props.onLeaveSpace,
    onRevokeSession: settings.revokeSession,
    onRevokeOtherSessions: settings.revokeOtherSessions,
    onRefreshSessions: settings.refreshSessions,
    get onSignOut() {
      return props.signOut;
    },
    get onSessionExpired() {
      return props.onSessionExpired;
    },
    get onEnterDeviceCode() {
      return props.onEnterDeviceCode;
    },
    get onSignOutEverywhere() {
      return props.signOutEverywhere;
    },
    onChangePassword: settings.changePassword,
    get onSetLab() {
      return props.onSetLab;
    },
    get onRetryFlags() {
      return props.onRetryFlags;
    },
  };

  return (
    <Show when={open()}>
      <SettingsDialog
        state={{
          get deployment() {
            return props.state.deployment;
          },
          get account() {
            return account();
          },
          get autoOpenPhoneConnect() {
            return props.autoOpenPhoneConnect?.() ?? false;
          },
          get providers() {
            return props.shell.providers;
          },
          get models() {
            return props.shell.models;
          },
          get computers() {
            return props.chat.computers;
          },
          get bots() {
            return props.chat.bots;
          },
          get vendors() {
            return props.state.vendors;
          },
          get lastProviderDefault() {
            return props.state.lastProviderDefault;
          },
          get lastProviderId() {
            return props.state.lastProviderId;
          },
          get catalog() {
            return props.state.catalog;
          },
          get users() {
            return props.state.users;
          },
          get members() {
            return props.state.members;
          },
          get knownMemberCount() {
            return props.chat.users?.length;
          },
          get invitations() {
            return props.state.invitations;
          },
          get allowPersonalProviders() {
            return props.state.allowPersonalProviders;
          },
          get defaultThinking() {
            return props.state.defaultThinking;
          },
          get spaceLimits() {
            return props.state.spaceLimits;
          },
          get usagePeriod() {
            return props.state.usagePeriod;
          },
          get myUsageKind() {
            return props.state.myUsageKind;
          },
          get myUsage() {
            return props.state.myUsage;
          },
          get myUsageStatus() {
            return props.state.myUsageStatus;
          },
          get spaceUsagePeriod() {
            return props.state.spaceUsagePeriod;
          },
          get spaceUsage() {
            return props.state.spaceUsage;
          },
          get spaceUsageStatus() {
            return props.state.spaceUsageStatus;
          },
          get spaceQuota() {
            return props.state.spaceQuota;
          },
          get spaceQuotaStatus() {
            return props.state.spaceQuotaStatus;
          },
          get quotaStatus() {
            return props.state.quotaStatus;
          },
          get spaceSettingsLoaded() {
            return props.state.spaceSettingsLoaded;
          },
          get computersCapability() {
            return props.state.computersCapability;
          },
          get adminComputers() {
            return props.state.adminComputers;
          },
          get computersStatus() {
            return props.state.computersStatus;
          },
          get adminComputersStatus() {
            return props.state.adminComputersStatus;
          },
          get catalogLoadStatus() {
            return props.state.catalogLoadStatus;
          },
          get usersStatus() {
            return props.state.usersStatus;
          },
          get providersStatus() {
            return props.state.providersStatus;
          },
          get policiesStatus() {
            return props.state.policiesStatus;
          },
          get invitationsStatus() {
            return props.state.invitationsStatus;
          },
          get sessions() {
            return props.state.sessions;
          },
          get sessionsStatus() {
            return props.state.sessionsStatus;
          },
          get spaceMuted() {
            return props.spaceMuted;
          },
          get inFlightMode() {
            return props.state.inFlightMode;
          },
          get approvalMode() {
            return props.state.approvalMode;
          },
          get autoReviewAvailable() {
            return props.state.autoReviewAvailable;
          },
          get reviewModelConfigured() {
            return props.state.reviewModelConfigured;
          },
          get reviewModelEffective() {
            return props.state.reviewModelEffective;
          },
          get approvalExceptions() {
            return props.state.approvalExceptions;
          },
          get rules() {
            return props.state.rules;
          },
          get rulesStatus() {
            return props.state.rulesStatus;
          },
          get labs() {
            return props.labs ?? [];
          },
          get flagsStatus() {
            return props.flagsStatus ?? "ready";
          },
          get busy() {
            return props.state.managing;
          },
          get error() {
            return props.state.manageError ? messageFor(props.state.manageError) : null;
          },
        }}
        actions={actions}
        commands={commands}
        vaultPanel={props.vaultPanel}
        sectionHead={props.sectionHead}
        section={section()}
        onSection={props.onSection}
        mobile={mobile()}
        devicePush={devicePush}
        soloLocal={props.soloLocal}
        memberCount={props.memberCount}
        hostIdentity={props.hostIdentity}
        onHostIdentityChange={props.onHostIdentityChange}
        lockedOutIfSignedOut={props.lockedOutIfSignedOut}
        notificationMuted={props.notificationMuted}
        notificationBusy={props.notificationBusy}
        onNotificationMute={props.onNotificationMute}
        channelsEnabled={channelsEnabled(props.featureFlags?.() ?? {})}
        boards={props.boards}
        groups={props.groups}
      />
    </Show>
  );
}
