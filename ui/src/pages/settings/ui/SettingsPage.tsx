// The settings page's surface: the Settings dialog, gated by the shell's route,
// with the page's model behind it. The shell keeps the dialog's phone history,
// the focus it gives back, and the session's sign-out paths.
import type { Accessor, StoreSetter } from "solid-js";
import { onSettled, Show } from "solid-js";
import type { Account, Bot, Commands, Computer, InFlightMode, Model, Provider } from "@/shared/api";
import { messageFor } from "@/shared/lib/errors";
import { createSettings, type SettingsSection } from "../model/settings";
import type { SettingsState } from "../model/store";
import SettingsDialog from "./SettingsDialog";
import { createDevicePushSetting } from "./settings/DevicePushSetting";

export interface SettingsPageProps {
  commands: Commands;
  state: SettingsState;
  setState: StoreSetter<SettingsState>;
  account: Accessor<Account>;
  setAccount: (account: Account) => void;
  // The shell's values the dialog lists: the Chat store's Computers and Bots,
  // and the shell's Providers and Models.
  chat: { computers: Computer[]; bots: Bot[] };
  shell: { providers: Provider[]; models: Model[] };
  setComputers: (computers: Computer[]) => void;
  readComputers: () => Promise<Computer[] | null>;
  setProvidersModels: (providers: Provider[], models: Model[]) => void;
  refreshVault: () => Promise<"ready" | "error" | "superseded">;
  peopleEvents: Accessor<number>;
  providerEvents: Accessor<number>;
  computerEvents: Accessor<number>;
  // The route the shell owns: the dialog is open, the section it shows, and
  // the narrow viewport's one-pane mode.
  open: Accessor<boolean>;
  section: Accessor<SettingsSection | null>;
  mobile: Accessor<boolean>;
  onSection: (section: SettingsSection | null) => void;
  onClose: () => void;
  // Opens one Bot's Chat and Screen from its Desktop row.
  onOpenDesktop: (bot: string) => void;
  onSessionExpired: () => void;
  signOut: () => void;
  signOutEverywhere: () => Promise<boolean>;
  spaceMuted: boolean;
  onSpaceMuted: (muted: boolean) => Promise<boolean>;
  loadMutes: () => Promise<void>;
  // The shell's guarded preference reader/writer; the Sending section uses
  // them so its answers obey the same arbitration as the startup read.
  readInFlightMode: () => Promise<void>;
  writeInFlightMode: (mode: InFlightMode) => Promise<void>;
}

export default function SettingsPage(props: SettingsPageProps) {
  const { commands, setState, account, open, section, mobile } = props;
  const devicePush = createDevicePushSetting();
  onSettled(() => void devicePush.initialise());
  const settings = createSettings({
    commands,
    state: props.state,
    setState,
    account,
    setAccount: props.setAccount,
    setComputers: props.setComputers,
    readComputers: props.readComputers,
    setProvidersModels: props.setProvidersModels,
    refreshVault: props.refreshVault,
    peopleEvents: props.peopleEvents,
    providerEvents: props.providerEvents,
    computerEvents: props.computerEvents,
    loadMutes: props.loadMutes,
    readInFlightMode: props.readInFlightMode,
    writeInFlightMode: props.writeInFlightMode,
    open,
    section,
  });

  return (
    <Show when={open()}>
      <SettingsDialog
        account={account()}
        providers={props.shell.providers}
        models={props.shell.models}
        computers={props.chat.computers}
        bots={props.chat.bots}
        vendors={props.state.vendors}
        catalog={props.state.catalog}
        hosted={props.state.hosted}
        yourSpacesUrl={props.state.yourSpacesUrl}
        users={props.state.users}
        invitations={props.state.invitations}
        welcomeBot={props.state.welcomeBot}
        standingWorkPaused={props.state.standingWorkPaused}
        spaceSettingsLoaded={props.state.spaceSettingsLoaded}
        computersCapability={props.state.computersCapability}
        adminComputers={props.state.adminComputers}
        computersStatus={props.state.computersStatus}
        adminComputersStatus={props.state.adminComputersStatus}
        catalogLoadStatus={props.state.catalogLoadStatus}
        usersStatus={props.state.usersStatus}
        providersStatus={props.state.providersStatus}
        policiesStatus={props.state.policiesStatus}
        invitationsStatus={props.state.invitationsStatus}
        sessions={props.state.sessions}
        sessionsStatus={props.state.sessionsStatus}
        vault={props.state.vault}
        vaultStatus={props.state.vaultStatus}
        spaceMuted={props.spaceMuted}
        onSpaceMuted={props.onSpaceMuted}
        inFlightMode={props.state.inFlightMode}
        onInFlightMode={settings.setInFlightMode}
        deviceCode={props.state.deviceCode}
        onDeviceCode={settings.setDeviceCode}
        section={section()}
        mobile={mobile()}
        busy={props.state.managing}
        error={props.state.manageError ? messageFor(props.state.manageError) : null}
        onSection={props.onSection}
        onClose={props.onClose}
        devicePush={devicePush}
        onCreate={settings.createComputer}
        onRefreshComputers={settings.refreshComputers}
        onRefreshAdminComputers={settings.refreshAdminComputers}
        onRefreshCatalog={async () => {
          await settings.refreshCatalogRead();
        }}
        onRefreshPeople={settings.refreshUsers}
        onRefreshProviders={settings.refreshProviders}
        onRefreshPolicies={async () => {
          await settings.refreshGeneral();
        }}
        onRefreshInvitations={settings.refreshInvitations}
        onRefreshVault={settings.refreshVaultRead}
        onRename={settings.renameComputer}
        onSetDesktopQuotas={settings.setDesktopQuotas}
        onStopAdminComputer={settings.stopAdminComputer}
        onOpenDesktop={props.onOpenDesktop}
        onWake={settings.wakeComputer}
        onStop={settings.stopComputer}
        onDelete={settings.deleteComputer}
        onShare={settings.shareComputer}
        onReset={settings.resetComputer}
        onAdd={settings.addComputer}
        onRevoke={settings.revokeComputer}
        onApproveDevice={settings.approveDevice}
        onConnect={settings.connectVendor}
        onProvider={settings.connectProvider}
        onReplaceKey={settings.replaceProviderKey}
        onRemove={settings.removeProvider}
        onRefresh={settings.refreshProviderModels}
        onDefault={settings.makeDefaultModel}
        onSet={settings.setModelOverrides}
        onResetModel={settings.resetModelFields}
        onPreviewCatalog={settings.previewCatalog}
        onPreviewProvider={settings.previewProvider}
        onCatalog={settings.refreshCatalog}
        onInvite={settings.createInvitation}
        onRevokeInvitation={settings.revokeInvitation}
        onSetRole={settings.setUserRole}
        onTransfer={settings.transferSpace}
        onWelcomeBot={settings.setWelcomeBot}
        onStandingWorkPaused={settings.setStandingWorkPaused}
        onAuthenticatorStart={settings.startAuthenticator}
        onAuthenticatorConfirm={settings.confirmAuthenticator}
        onAuthenticatorRemove={settings.removeAuthenticator}
        onAuthenticatorReset={settings.resetAuthenticator}
        onRevokeSession={settings.revokeSession}
        onRefreshSessions={settings.refreshSessions}
        onSignOut={props.signOut}
        onSessionExpired={props.onSessionExpired}
        onSignOutEverywhere={props.signOutEverywhere}
        onChangePassword={settings.changePassword}
        onVaultRemove={settings.removeVaultEntry}
        onVaultUpdate={settings.updateVaultEntry}
        onVaultReplace={settings.replaceVaultValue}
      />
    </Show>
  );
}
