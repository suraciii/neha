import { createEffect, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type {
  Account,
  AuthenticatorStart,
  Bot,
  CatalogPreview,
  CatalogStatus,
  CatalogVendor,
  Computer,
  CreatedInvitation,
  InFlightMode,
  Invitation,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  Session,
  ThinkingLevel,
  User,
  VaultEntry,
  VaultUpdate,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import Icon from "@/shared/ui/Icon";
import type { CustomProviderInput } from "@/shared/ui/ProviderConnectForm";
import type { SettingsSection } from "../model/settings";
import type {
  AdminComputer,
  DesktopCapability,
  SessionsStatus,
  SettingsReadStatus,
} from "../model/store";
import ModelSection from "./ModelSection";
import AccountSection from "./settings/AccountSection";
import ComputersSection from "./settings/ComputersSection";
import type { DevicePushSettingController } from "./settings/DevicePushSetting";
import GeneralSection from "./settings/GeneralSection";
import InvitationsSection from "./settings/InvitationsSection";
import MembersSection from "./settings/MembersSection";
import NotificationsSection from "./settings/NotificationsSection";
import PreferencesSection from "./settings/PreferencesSection";
import SpaceComputersSection from "./settings/SpaceComputersSection";
import { createSettingsSectionState, disarmSettingsConfirmations } from "./settings/sectionState";
import VaultSection from "./settings/VaultSection";

// The glyph each section's row shows.
const SECTION_ICON: Record<SettingsSection, string> = {
  preferences: "contrast",
  models: "cpu",
  computers: "monitor",
  "space-computers": "monitor",
  general: "settings",
  vault: "lock",
  members: "users",
  invitations: "message",
  notifications: "bell",
  account: "shield",
};

// Personal settings come first: every User can act on them. Space governance
// follows, with each group kept inside the five-item working-memory limit.
type SettingsGroup = "personal" | "space";

const SETTINGS_GROUPS: { group: SettingsGroup; sections: SettingsSection[] }[] = [
  {
    group: "personal",
    sections: ["preferences", "notifications", "vault", "computers", "account"],
  },
  {
    group: "space",
    sections: ["general", "models", "space-computers", "members", "invitations"],
  },
];

// What each group is called in the User's words.
const GROUP_LABEL: Record<SettingsGroup, MessageKey> = {
  space: "settings.group.space",
  personal: "settings.group.personal",
};

interface SettingsDialogProps {
  account: Account;
  providers: Provider[];
  models: Model[];
  // The Computers the signed-in User added or created, listed under Personal.
  computers: Computer[];
  // Every Bot, so a Computer says which Bots work on it.
  bots: Bot[];
  // Every vendor the catalog knows that this Space can connect.
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  hosted: boolean | null;
  yourSpacesUrl: string | null;
  // The Space's Users, in the order they joined, and the invitations that still
  // admit a User. A Member reads the Users; only the Space Owner and the Admins
  // read the invitations.
  users: User[];
  invitations: Invitation[];
  // Whether a User receives the initial Bot. Every User reads it; only the
  // Space Owner and the Admins change it.
  welcomeBot: boolean;
  // A completed policy read supplies actual values, which stay readable while
  // a reread waits or fails.
  spaceSettingsLoaded: boolean;
  // Whether an Admin paused all Standing Work. Every User reads it; only the
  // Space Owner and the Admins change it.
  standingWorkPaused?: boolean;
  // Whether this Space runs managed Desktops and how many the caller may hold.
  computersCapability: DesktopCapability;
  // Every Hosted Computer, for the Space Owner or an Admin.
  adminComputers: AdminComputer[];
  computersStatus: SettingsReadStatus;
  adminComputersStatus: SettingsReadStatus;
  // Each section owns its read state, so a failed list can offer Retry without
  // replacing the rows the Space already supplied.
  catalogLoadStatus: SettingsReadStatus;
  usersStatus: SettingsReadStatus;
  providersStatus: SettingsReadStatus;
  policiesStatus: SettingsReadStatus;
  invitationsStatus: SettingsReadStatus;
  vaultStatus: SettingsReadStatus;
  onRefreshComputers: () => Promise<void>;
  onRefreshAdminComputers: () => Promise<void>;
  onRefreshCatalog: () => Promise<void>;
  onRefreshPeople: () => Promise<void>;
  onRefreshProviders: () => Promise<void>;
  onRefreshPolicies: () => Promise<void>;
  onRefreshInvitations: () => Promise<void>;
  onRefreshVault: () => Promise<void>;
  // The clients signed in as this User, which the Account section lists.
  sessions: Session[];
  sessionsStatus: SessionsStatus;
  // The signed-in User's Vault entries. A value is never part of one.
  vault: VaultEntry[];
  // The signed-in User's whole-Space notification mute.
  spaceMuted: boolean;
  onSpaceMuted: (muted: boolean) => Promise<boolean>;
  // How the signed-in User's Messages behave while a Bot's Run works.
  inFlightMode: InFlightMode;
  onInFlightMode: (mode: InFlightMode) => Promise<boolean>;
  // The terminal code the Devices form holds and approves.
  deviceCode: string;
  onDeviceCode: (code: string) => void;
  // The section the dialog shows on the right, or null until the User chooses
  // one. The dialog remembers the choice while the page lives.
  section: SettingsSection | null;
  // A narrow viewport shows one pane at a time: the section list, or the chosen
  // section with Back returning to the list.
  mobile: boolean;
  // A write is on its way to the Space.
  busy: boolean;
  error: string | null;
  // Chooses the section beside the list, or null to show the list alone on a
  // narrow viewport.
  onSection: (section: SettingsSection | null) => void;
  // Closes the dialog, returning focus to the account menu that opened it.
  onClose: () => void;
  devicePush: DevicePushSettingController;
  // Creates a Hosted Computer with the name and sharing the User chooses.
  onCreate: (input: { name: string; sharing: Computer["sharing"] }) => Promise<boolean>;
  // Renames a Desktop.
  onRename: (computer: string, name: string) => Promise<boolean>;
  // Changes the Space's Desktop quotas; only the Space Owner or an Admin may.
  onSetDesktopQuotas: (perUser: number, perSpace: number) => Promise<boolean>;
  // Force-stops any listed Hosted Computer's worker.
  onStopAdminComputer: (computer: string) => Promise<boolean>;
  // Opens one Bot's Chat and Screen from its Desktop row.
  onOpenDesktop: (bot: string) => void;
  // Wakes or stops a managed Desktop.
  onWake: (computer: string) => Promise<boolean>;
  onStop: (computer: string) => Promise<boolean>;
  // Deletes an empty Desktop, once its owner confirms it.
  onDelete: (computer: string) => Promise<boolean>;
  // Makes an exclusive Hosted Computer shared, so another Bot may use it.
  onShare: (computer: string) => Promise<boolean>;
  // Clears a Hosted Computer's Workspace, once the Admin confirms it.
  onReset: (computer: string) => Promise<boolean>;
  // Adds a Local Computer whose machine printed a pairing code.
  onAdd: (code: string) => Promise<boolean>;
  // Revokes a Local Computer's credential and disconnects its daemon.
  onRevoke: (computer: string) => Promise<boolean>;
  // Approves a CLI's device code, signing that terminal in as this account.
  onApproveDevice: (code: string) => Promise<boolean>;
  onConnect: (input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: ProviderProtocol | null;
    thinking: ThinkingLevel | null;
  }) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  onRefresh: (provider: string) => Promise<boolean>;
  onReplaceKey: (provider: string, apiKey: string) => Promise<boolean>;
  onRemove: (provider: string) => Promise<boolean>;
  onDefault: (model: string) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onResetModel: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onPreviewCatalog: (
    vendor: string,
    protocol: ProviderProtocol | null,
  ) => Promise<CatalogPreview | null>;
  onPreviewProvider: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    metadataVendor: string | null;
  }) => Promise<ProviderPreviewResult | null>;
  onCatalog: () => Promise<boolean>;
  // Makes an invitation with an optional label and answers it once, so its link
  // and QR code show in the panel that creates them. The Space never reads the
  // link back.
  onInvite: (label: string) => Promise<CreatedInvitation | null>;
  // Revokes one pending invitation.
  onRevokeInvitation: (invitation: string) => Promise<boolean>;
  // Changes another User's role; only the Space Owner may.
  onSetRole: (user: string, role: "admin" | "member") => Promise<boolean>;
  // Gives the Space to another User; only the Space Owner may.
  onTransfer: (user: string) => Promise<boolean>;
  // Turns the First Bot setting on or off; only the Space Owner or an Admin may.
  onWelcomeBot: (value: boolean) => Promise<boolean>;
  // Pauses or resumes all Standing Work; only the Space Owner or an Admin may.
  onStandingWorkPaused?: (value: boolean) => Promise<boolean>;
  onAuthenticatorStart: () => Promise<AuthenticatorStart | null>;
  onAuthenticatorConfirm: (code: string) => Promise<boolean>;
  onAuthenticatorRemove: (code: string) => Promise<boolean>;
  onAuthenticatorReset: (user: string) => Promise<boolean>;
  // Ends one of the User's other sessions.
  onRevokeSession: (session: string) => Promise<boolean>;
  // Reads the Account section's Sessions again after a failed read.
  onRefreshSessions: () => Promise<void>;
  // Signs this client out, or every client of the User out.
  onSignOut: () => void;
  onSessionExpired: () => void;
  onSignOutEverywhere: () => Promise<boolean>;
  // Changes the User's password, which ends the User's other sessions.
  onChangePassword: (current: string, next: string) => Promise<boolean>;
  // Removes one Vault entry the reader owns. The value is never read back.
  onVaultRemove: (entry: string) => Promise<boolean>;
  // Changes one Vault entry's label, hint, or Bots. Only the named fields
  // change; the Space keeps the rest.
  onVaultUpdate: (input: VaultUpdate) => Promise<boolean>;
  // Replaces one Vault entry's value. The value is write-only and never read
  // back.
  onVaultReplace: (entry: string, value: string) => Promise<boolean>;
}

export default function SettingsDialog(props: SettingsDialogProps) {
  // Section state belongs to the dialog, so a phone's Back can unmount the
  // pane without losing a one-time invitation or an unfinished form.
  const sections = createSettingsSectionState();
  // The one note above the panes. Sections keep their drafts and confirmations,
  // and tell the dialog when a write replaces or clears this shared message.
  const [note, setNote] = createSignal<string | null>(null);
  function showNote(next: MessageKey | null) {
    setNote(next === null ? null : t(next));
  }

  // What the signed-in account may do here: the Space Owner and the Admins make
  // and revoke invitations, and only the Space Owner changes a role or
  // transfers the Space.
  const administers = () => props.account.is_admin;
  // The switch shows the value the Admin just chose while the write is on its
  // way: a switch that snapped back would say the press did nothing. When the
  // answer lands, the Space's value is the one it shows again.
  const [standingPauseWanted, setStandingPauseWanted] = createSignal<boolean | null>(null);
  const standingPaused = () => standingPauseWanted() ?? props.standingWorkPaused ?? false;
  async function chooseStandingWorkPaused(value: boolean) {
    setStandingPauseWanted(value);
    const changed = await props.onStandingWorkPaused?.(value);
    setStandingPauseWanted(null);
    return changed ?? false;
  }

  // What one section is called, in the User's words.
  function titleOf(section: SettingsSection): string {
    return t(`settings.section.${section}`);
  }

  // Whether this User may read one section. A section this build does not know
  // is never readable, so a step an older client wrote falls back to the first
  // section. A User who is neither the Space Owner nor an Admin sees no Space
  // Computers or Invitations section: those lists belong to the accounts that
  // administer the Space.
  const reads = (section: SettingsSection) =>
    SETTINGS_GROUPS.some(({ sections }) => sections.includes(section)) &&
    ((section !== "space-computers" && section !== "invitations") || administers()) &&
    (section !== "invitations" || props.hosted === false);

  // The same sections under the group that names their context. A group whose
  // only rows this User may not read draws no heading.
  const groups = () =>
    SETTINGS_GROUPS.map(({ group, sections: ids }) => ({
      group,
      entries: ids.filter(reads).map((section) => ({ section, icon: SECTION_ICON[section] })),
    })).filter(({ entries }) => entries.length > 0);

  // The section the pane shows. A page that has not chosen one yet shows the
  // first section, which is where its list starts. A section this User may not
  // read — a remembered Space Computers or Invitations choice after a role
  // change, or a step an older client wrote — falls back to that first section
  // rather than leaving the pane empty.
  const shown = (): SettingsSection => {
    const chosen = props.section;
    return chosen !== null && reads(chosen) ? chosen : "preferences";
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
    props.section === null ? (props.mobile ? null : "preferences") : shown();

  // The dialog holds the keyboard while it is open, and opening it puts focus
  // on Close, so a keyboard reader can leave the way they arrived.
  let panel: HTMLDivElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  onCleanup(holdFocusIn({ panel: () => panel, fallback: () => closeButton }));
  onSettled(() => closeButton?.focus());

  // A narrow viewport replaces the list with the section the User chose. Back
  // sits in the fixed head, so it stays in place while the section scrolls; it
  // returns the keyboard to the row that opened the section.
  function openSection(section: SettingsSection) {
    disarmSettingsConfirmations(sections);
    props.onSection(section);
    if (props.mobile) {
      queueMicrotask(() => panel?.querySelector<HTMLElement>(".settings__back")?.focus());
    }
  }

  function backToSections() {
    const section = shown();
    disarmSettingsConfirmations(sections);
    props.onSection(null);
    queueMicrotask(() =>
      panel?.querySelector<HTMLElement>(`.settings__item[data-section="${section}"]`)?.focus(),
    );
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog settings"
        role="dialog"
        aria-modal="true"
        aria-busy={props.busy ? "true" : "false"}
        aria-labelledby="settings-title"
        ref={panel}
      >
        <header class="dialog__head">
          {/* On a narrow viewport the pane replaces the list, so Back lives in
              the head that stays fixed above the scrolling section. Opening
              the pane puts the keyboard on it first, and the title names the
              section the head now carries. */}
          <Show when={props.mobile && props.section !== null}>
            <button
              class="settings__back"
              type="button"
              aria-label={t("settings.back")}
              onClick={backToSections}
            >
              <Icon name="chevron-left" size="sm" />
            </button>
          </Show>
          <h1 class="dialog__title" id="settings-title">
            {props.mobile && props.section !== null ? titleOf(shown()) : t("settings.title")}
          </h1>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("settings.close")}
            onClick={props.onClose}
            ref={closeButton}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>

        <Show when={props.error}>
          <div class="banner banner--error dialog__error" role="alert">
            <Icon name="alert" size="sm" />
            {props.error}
          </div>
        </Show>
        <Show when={note()}>
          <p class="dialog__note" role="status">
            {note()}
          </p>
        </Show>

        <div class="settings__body">
          <Show when={!props.mobile || props.section === null}>
            <nav class="settings__nav" aria-label={t("settings.sections")}>
              <For each={groups()}>
                {(group) => (
                  <div class="settings__group">
                    <h2 class="settings__group-title">{t(GROUP_LABEL[group.group])}</h2>
                    <For each={group.entries}>
                      {(entry) => (
                        <button
                          class={`settings__item${active() === entry.section ? " is-active" : ""}`}
                          type="button"
                          data-section={entry.section}
                          aria-current={active() === entry.section ? "page" : undefined}
                          onClick={() => openSection(entry.section)}
                        >
                          <Icon name={entry.icon} size="sm" />
                          <span class="settings__item-name">
                            {t(`settings.section.${entry.section}`)}
                          </span>
                        </button>
                      )}
                    </For>
                  </div>
                )}
              </For>
            </nav>
          </Show>

          <Show when={!props.mobile || props.section !== null}>
            <section class="settings__pane" aria-label={titleOf(shown())}>
              <PreferencesSection
                shown={shown() === "preferences"}
                inFlightMode={props.inFlightMode}
                busy={props.busy}
                onInFlightMode={props.onInFlightMode}
                onNote={showNote}
              />

              <Show when={shown() === "models"}>
                <ModelSection
                  state={sections.models}
                  providers={props.providers}
                  models={props.models}
                  catalogLoadStatus={props.catalogLoadStatus}
                  providersStatus={props.providersStatus}
                  vendors={props.vendors}
                  catalog={props.catalog}
                  admin={props.account.is_admin}
                  busy={props.busy}
                  onConnect={props.onConnect}
                  onProvider={props.onProvider}
                  onRefresh={props.onRefresh}
                  onRefreshCatalog={props.onRefreshCatalog}
                  onRefreshProviders={props.onRefreshProviders}
                  onReplaceKey={props.onReplaceKey}
                  onRemove={props.onRemove}
                  onDefault={props.onDefault}
                  onSet={props.onSet}
                  onReset={props.onResetModel}
                  onPreviewCatalog={props.onPreviewCatalog}
                  onPreviewProvider={props.onPreviewProvider}
                  onCatalog={props.onCatalog}
                  onNote={showNote}
                />
              </Show>

              <GeneralSection
                state={sections.members}
                shown={shown() === "general"}
                welcomeBot={props.welcomeBot}
                standingWorkPaused={standingPaused()}
                loaded={props.spaceSettingsLoaded}
                status={props.policiesStatus}
                canManage={administers() && props.hosted !== null}
                busy={props.busy}
                onRefresh={props.onRefreshPolicies}
                onWelcomeBot={props.onWelcomeBot}
                onStandingWorkPaused={chooseStandingWorkPaused}
              />

              <ComputersSection
                state={sections.computers}
                shown={shown() === "computers"}
                computers={props.computers}
                bots={props.bots}
                computersCapability={props.computersCapability}
                status={props.computersStatus}
                onRefresh={props.onRefreshComputers}
                busy={props.busy}
                onCreate={props.onCreate}
                onRename={props.onRename}
                onOpenDesktop={props.onOpenDesktop}
                onWake={props.onWake}
                onStop={props.onStop}
                onDelete={props.onDelete}
                onShare={props.onShare}
                onReset={props.onReset}
                onAdd={props.onAdd}
                onRevoke={props.onRevoke}
                onNote={showNote}
              />

              <Show when={shown() === "space-computers" && administers()}>
                <SpaceComputersSection
                  state={sections.spaceComputers}
                  capability={props.computersCapability}
                  adminComputers={props.adminComputers}
                  status={props.adminComputersStatus}
                  onRefresh={props.onRefreshAdminComputers}
                  busy={props.busy}
                  onSetDesktopQuotas={props.onSetDesktopQuotas}
                  onStopAdminComputer={props.onStopAdminComputer}
                  onNote={showNote}
                />
              </Show>

              <NotificationsSection
                state={sections.notifications}
                shown={shown() === "notifications"}
                spaceMuted={props.spaceMuted}
                onSpaceMuted={props.onSpaceMuted}
                devicePush={props.devicePush}
              />

              <VaultSection
                state={sections.vault}
                shown={shown() === "vault"}
                vault={props.vault}
                bots={props.bots}
                status={props.vaultStatus}
                busy={props.busy}
                error={props.error}
                onRefresh={props.onRefreshVault}
                onVaultRemove={props.onVaultRemove}
                onVaultUpdate={props.onVaultUpdate}
                onVaultReplace={props.onVaultReplace}
                onNote={showNote}
              />

              <MembersSection
                state={sections.members}
                shown={shown() === "members"}
                account={props.account}
                hosted={props.hosted}
                users={props.users}
                status={props.usersStatus}
                canManage={administers() && props.hosted !== null}
                busy={props.busy}
                onSetRole={props.onSetRole}
                onTransfer={props.onTransfer}
                onAuthenticatorReset={props.onAuthenticatorReset}
                onRefresh={props.onRefreshPeople}
                onNote={showNote}
              />

              {/* Only the Space Owner and the Admins make and revoke invitations,
                  so no other User reads this section or its navigation row. */}
              <InvitationsSection
                state={sections.invitations}
                shown={shown() === "invitations" && administers() && props.hosted === false}
                invitations={props.invitations}
                status={props.invitationsStatus}
                busy={props.busy}
                onRefresh={props.onRefreshInvitations}
                onInvite={props.onInvite}
                onRevokeInvitation={props.onRevokeInvitation}
                onNote={showNote}
              />

              <AccountSection
                state={sections.account}
                shown={shown() === "account"}
                account={props.account}
                hosted={props.hosted}
                yourSpacesUrl={props.yourSpacesUrl}
                users={props.users}
                sessions={props.sessions}
                sessionsStatus={props.sessionsStatus}
                deviceCode={props.deviceCode}
                onDeviceCode={props.onDeviceCode}
                onApproveDevice={props.onApproveDevice}
                busy={props.busy}
                error={props.error}
                onAuthenticatorStart={props.onAuthenticatorStart}
                onAuthenticatorConfirm={props.onAuthenticatorConfirm}
                onAuthenticatorRemove={props.onAuthenticatorRemove}
                onRevokeSession={props.onRevokeSession}
                onRefreshSessions={props.onRefreshSessions}
                onSignOut={props.onSignOut}
                onSessionExpired={props.onSessionExpired}
                onSignOutEverywhere={props.onSignOutEverywhere}
                onChangePassword={props.onChangePassword}
                onNote={showNote}
              />
            </section>
          </Show>
        </div>
      </div>
    </div>
  );
}
