import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type {
  Account,
  AuthenticatorStart,
  Bot,
  CatalogStatus,
  CatalogVendor,
  Computer,
  CreatedInvitation,
  InFlightMode,
  Invitation,
  Model,
  Provider,
  ProviderProtocol,
  Session,
  ThinkingLevel,
  User,
  VaultEntry,
  VaultUpdate,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { setTheme, type ThemePreference, themePreference } from "@/shared/lib/theme";
import Icon from "@/shared/ui/Icon";
import type { SettingsSection } from "../model/settings";
import type { AdminComputer, DesktopCapability } from "../model/store";
import ModelSection from "./ModelSection";
import AccountSection from "./settings/AccountSection";
import CatalogSection from "./settings/CatalogSection";
import ComputersSection from "./settings/ComputersSection";
import DevicesSection from "./settings/DevicesSection";
import InvitationsSection from "./settings/InvitationsSection";
import MembersSection from "./settings/MembersSection";
import NotificationsSection from "./settings/NotificationsSection";
import { createSettingsSectionState } from "./settings/sectionState";
import VaultSection from "./settings/VaultSection";

// The glyph each section's row shows.
const SECTION_ICON: Record<SettingsSection, string> = {
  models: "cpu",
  computers: "monitor",
  vault: "lock",
  members: "users",
  invitations: "message",
  devices: "key",
  notifications: "bell",
  sending: "send",
  catalog: "book",
  account: "shield",
  appearance: "contrast",
};

// The context each group of sections serves: the Space's runtime, the Space's
// people, and the signed-in User's own settings.
type SettingsGroup = "space" | "team" | "personal";

const SETTINGS_GROUPS: { group: SettingsGroup; sections: SettingsSection[] }[] = [
  { group: "space", sections: ["models", "computers", "catalog"] },
  { group: "team", sections: ["members", "invitations"] },
  {
    group: "personal",
    sections: ["vault", "devices", "sending", "notifications", "account", "appearance"],
  },
];

// What each group is called in the User's words.
const GROUP_LABEL: Record<SettingsGroup, MessageKey> = {
  space: "settings.group.space",
  team: "settings.group.team",
  personal: "settings.group.personal",
};

// The two in-flight modes, in the order the Sending section offers them: the
// default first.
const SENDING_CHOICES: {
  value: InFlightMode;
  label: MessageKey;
  hint: MessageKey;
  icon: string;
}[] = [
  {
    value: "steer",
    label: "settings.sending.steer",
    hint: "settings.sending.steer.hint",
    icon: "message",
  },
  {
    value: "queue",
    label: "settings.sending.queue",
    hint: "settings.sending.queue.hint",
    icon: "clock",
  },
];

// The three theme choices the Appearance section offers, in the order it offers
// them: the default first, then the two pinned themes.
const THEME_CHOICES: {
  value: ThemePreference;
  label: MessageKey;
  hint?: MessageKey;
  icon: string;
}[] = [
  {
    value: "system",
    label: "settings.appearance.system",
    hint: "settings.appearance.system.hint",
    icon: "monitor",
  },
  {
    value: "light",
    label: "settings.appearance.light",
    icon: "sun",
  },
  {
    value: "dark",
    label: "settings.appearance.dark",
    icon: "moon",
  },
];

interface SettingsDialogProps {
  account: Account;
  providers: Provider[];
  models: Model[];
  // Every Computer this Space can use, which is what the Computers section lists.
  computers: Computer[];
  // Every Bot, so a Computer says which Bots work on it.
  bots: Bot[];
  // Every vendor the catalog knows that this Space can connect.
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  // The Space's Users, in the order they joined, and the invitations that still
  // admit a User. A Member reads the Users; only the Space Owner and the Admins
  // read the invitations.
  users: User[];
  invitations: Invitation[];
  // Whether a User who joins receives My Bot. Every User reads it; only the
  // Space Owner and the Admins change it.
  welcomeBot: boolean;
  // Whether an Admin paused all Standing Work. Every User reads it; only the
  // Space Owner and the Admins change it.
  standingWorkPaused?: boolean;
  // Whether this Space runs managed Desktops and how many the caller may hold.
  computersCapability: DesktopCapability;
  // Every Hosted Computer, for the Space Owner or an Admin.
  adminComputers: AdminComputer[];
  // The clients signed in as this User, which the Account section lists.
  sessions: Session[];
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
  onRefresh: (provider: string) => Promise<boolean>;
  onReplaceKey: (provider: string, apiKey: string) => Promise<boolean>;
  onRemove: (provider: string) => Promise<boolean>;
  onDefault: (model: string) => Promise<boolean>;
  // Replaces the values a manual Model sends for its thinking levels, or
  // resets them to the protocol's defaults when the levels are null.
  onThinking: (
    model: string,
    levels: { level: ThinkingLevel; api: string | null }[] | null,
  ) => Promise<boolean>;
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
  // Signs this client out, or every client of the User out.
  onSignOut: () => void;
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

  // The Sending section keeps the value the User chose while the write is on
  // its way, then shows what the Space recorded.
  async function chooseInFlightMode(mode: InFlightMode) {
    const saved = await props.onInFlightMode(mode);
    if (!saved) showNote("settings.sending.error");
  }

  // What one section is called, in the User's words.
  function titleOf(section: SettingsSection): string {
    return t(`settings.section.${section}`);
  }

  // Whether this User may read one section. A section this build does not know
  // is never readable, so a step an older client wrote falls back to the first
  // section. A User who is neither the Space Owner nor an Admin sees no
  // Invitations section: that list belongs to the accounts that manage
  // invitations.
  const reads = (section: SettingsSection) =>
    SETTINGS_GROUPS.some(({ sections }) => sections.includes(section)) &&
    (section !== "invitations" || administers());

  // The same sections under the group that names their context. A group whose
  // only rows this User may not read draws no heading.
  const groups = () =>
    SETTINGS_GROUPS.map(({ group, sections: ids }) => ({
      group,
      entries: ids.filter(reads).map((section) => ({ section, icon: SECTION_ICON[section] })),
    })).filter(({ entries }) => entries.length > 0);

  // The section the pane shows. A page that has not chosen one yet shows the
  // first section, which is where its list starts. A section this User may not
  // read — a remembered Invitations choice after a role change, or a step an
  // older client wrote — falls back to that first section rather than leaving
  // the pane empty.
  const shown = (): SettingsSection => {
    const chosen = props.section;
    return chosen !== null && reads(chosen) ? chosen : "models";
  };
  // The section the list marks as the one open. A narrow viewport starts on the
  // list, where no section is open yet.
  const active = (): SettingsSection | null =>
    props.section === null ? (props.mobile ? null : "models") : shown();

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
    props.onSection(section);
    if (props.mobile) {
      queueMicrotask(() => panel?.querySelector<HTMLElement>(".settings__back")?.focus());
    }
  }

  function backToSections() {
    const section = shown();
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
              <Show when={shown() === "models"}>
                <ModelSection
                  providers={props.providers}
                  models={props.models}
                  vendors={props.vendors}
                  admin={props.account.is_admin}
                  busy={props.busy}
                  onConnect={props.onConnect}
                  onRefresh={props.onRefresh}
                  onReplaceKey={props.onReplaceKey}
                  onRemove={props.onRemove}
                  onDefault={props.onDefault}
                  onThinking={props.onThinking}
                />
              </Show>

              <CatalogSection
                shown={shown() === "catalog"}
                catalog={props.catalog}
                admin={props.account.is_admin}
                busy={props.busy}
                onCatalog={props.onCatalog}
                onNote={showNote}
              />

              <ComputersSection
                state={sections.computers}
                shown={shown() === "computers"}
                admin={props.account.is_admin}
                computers={props.computers}
                bots={props.bots}
                computersCapability={props.computersCapability}
                adminComputers={props.adminComputers}
                busy={props.busy}
                onCreate={props.onCreate}
                onRename={props.onRename}
                onSetDesktopQuotas={props.onSetDesktopQuotas}
                onStopAdminComputer={props.onStopAdminComputer}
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

              <Show when={shown() === "sending"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.sending")}</h2>
                  <div class="rows" role="radiogroup" aria-label={t("settings.sending.choices")}>
                    <For each={SENDING_CHOICES}>
                      {(choice) => (
                        <label class="row settings-choice">
                          <span class="settings-choice__icon">
                            <Icon name={choice.icon} size="sm" />
                          </span>
                          <span class="row__text">
                            <span class="row__name">{t(choice.label)}</span>
                            <span class="row__meta">{t(choice.hint)}</span>
                          </span>
                          <input
                            class="settings-choice__input"
                            type="radio"
                            name="in_flight_mode"
                            value={choice.value}
                            checked={props.inFlightMode === choice.value}
                            disabled={props.busy}
                            onChange={() => void chooseInFlightMode(choice.value)}
                          />
                        </label>
                      )}
                    </For>
                  </div>
                </section>
              </Show>

              <NotificationsSection
                state={sections.notifications}
                shown={shown() === "notifications"}
                spaceMuted={props.spaceMuted}
                onSpaceMuted={props.onSpaceMuted}
              />

              <VaultSection
                state={sections.vault}
                shown={shown() === "vault"}
                vault={props.vault}
                bots={props.bots}
                busy={props.busy}
                error={props.error}
                onVaultRemove={props.onVaultRemove}
                onVaultUpdate={props.onVaultUpdate}
                onVaultReplace={props.onVaultReplace}
                onNote={showNote}
              />

              <DevicesSection
                shown={shown() === "devices"}
                busy={props.busy}
                deviceCode={props.deviceCode}
                onDeviceCode={props.onDeviceCode}
                onApproveDevice={props.onApproveDevice}
                onNote={showNote}
              />

              <MembersSection
                state={sections.members}
                shown={shown() === "members"}
                account={props.account}
                users={props.users}
                welcomeBot={props.welcomeBot}
                standingWorkPaused={standingPaused()}
                canManage={administers()}
                busy={props.busy}
                onSetRole={props.onSetRole}
                onTransfer={props.onTransfer}
                onWelcomeBot={props.onWelcomeBot}
                onStandingWorkPaused={chooseStandingWorkPaused}
                onAuthenticatorReset={props.onAuthenticatorReset}
                onNote={showNote}
              />

              {/* Only the Space Owner and the Admins make and revoke invitations,
                  so no other User reads this section or its navigation row. */}
              <InvitationsSection
                state={sections.invitations}
                shown={shown() === "invitations" && administers()}
                invitations={props.invitations}
                busy={props.busy}
                onInvite={props.onInvite}
                onRevokeInvitation={props.onRevokeInvitation}
                onNote={showNote}
              />

              <AccountSection
                state={sections.account}
                shown={shown() === "account"}
                account={props.account}
                users={props.users}
                sessions={props.sessions}
                busy={props.busy}
                error={props.error}
                onAuthenticatorStart={props.onAuthenticatorStart}
                onAuthenticatorConfirm={props.onAuthenticatorConfirm}
                onAuthenticatorRemove={props.onAuthenticatorRemove}
                onRevokeSession={props.onRevokeSession}
                onSignOut={props.onSignOut}
                onSignOutEverywhere={props.onSignOutEverywhere}
                onChangePassword={props.onChangePassword}
                onNote={showNote}
              />

              <Show when={shown() === "appearance"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.appearance")}</h2>
                  <div class="rows" role="radiogroup" aria-label={t("settings.appearance.choices")}>
                    <For each={THEME_CHOICES}>
                      {(choice) => (
                        <label class="row settings-choice">
                          <span class="settings-choice__icon">
                            <Icon name={choice.icon} size="sm" />
                          </span>
                          <span class="row__text">
                            <span class="row__name">{t(choice.label)}</span>
                            <Show when={choice.hint}>
                              {(hint) => <span class="row__meta">{t(hint())}</span>}
                            </Show>
                          </span>
                          <input
                            class="settings-choice__input"
                            type="radio"
                            name="theme"
                            value={choice.value}
                            checked={themePreference() === choice.value}
                            onChange={() => setTheme(choice.value)}
                          />
                        </label>
                      )}
                    </For>
                  </div>
                </section>
              </Show>
            </section>
          </Show>
        </div>
      </div>
    </div>
  );
}
