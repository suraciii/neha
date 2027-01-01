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
import { channelsEnabled } from "@/shared/lib/flags";
import type { SettingsSection } from "../model/route";
import { createSettings } from "../model/settings";
import type { SettingsState, SharedSettingsReads } from "../model/store";
import { SettingsDialogContent, type SettingsSectionHead } from "./SettingsDialog";
import type { CompanionSettingsController } from "./settings/companionSettings";
import { createDevicePushSetting } from "./settings/DevicePushSetting";
import type { LabsFlagsStatus } from "./settings/LabsGroup";
import { createSettingsPagePorts, SettingsPortsProvider } from "./settingsContext";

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
  // The shell's embedded Plugins and Automations sections.
  pluginsPanel?: () => JSX.Element;
  pluginsHead?: () => SettingsSectionHead | null;
  automationsPanel?: () => JSX.Element;
  automationsHead?: () => SettingsSectionHead | null;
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
  /** The desktop shell's companion settings, shared by Labs and Preferences. */
  companion?: CompanionSettingsController;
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

  const ports = createSettingsPagePorts(props, account, settings);

  return (
    <Show when={open()}>
      <SettingsPortsProvider value={ports}>
        <SettingsDialogContent
          commands={commands}
          vaultPanel={props.vaultPanel}
          sectionHead={props.sectionHead}
          pluginsPanel={props.pluginsPanel}
          pluginsHead={props.pluginsHead}
          automationsPanel={props.automationsPanel}
          automationsHead={props.automationsHead}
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
          companion={props.companion}
        />
      </SettingsPortsProvider>
    </Show>
  );
}
