// The settings page's model: the reads and commands the dialog runs for the
// Space's Providers, Models, Computers, Vault, People, Devices, catalog and
// account, and the record events that ask it to read again. The shell owns the
// dialog's route, its phone history and the session's sign-out; the page owns
// everything the dialog does.
import type { Accessor, StoreSetter } from "solid-js";
import { createEffect, onCleanup } from "solid-js";
import type {
  Account,
  AuthenticatorStart,
  CatalogPreview,
  CatalogRefreshResult,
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
  SpaceSettings,
  ThinkingLevel,
  User,
  VaultReplaceResult,
  VaultUpdate,
  VaultUpdateResult,
} from "@/shared/api";
import { type Commands, ProtocolError } from "@/shared/api";
import { type CustomProviderInput, customProviderArguments } from "@/shared/ui/ProviderConnectForm";
import type { AdminComputer, DesktopCapability, SettingsState } from "./store";

// What the Settings dialog lists: the Providers, the Models, the Computers, the
// Vault, the People, the Devices, the catalog, the reader's own account, or the
// theme this browser draws. The dialog shows one list of sections, and the
// chosen section beside it.
export type SettingsSection =
  | "preferences"
  | "models"
  | "computers"
  | "space-computers"
  | "general"
  | "vault"
  | "members"
  | "invitations"
  | "notifications"
  | "account";

// A phone can keep a section name written by an older client. Read the name it
// means now rather than leaving the pane on a section this build removed.
export function normalizeSettingsSection(value: unknown): SettingsSection | null {
  if (value === "appearance" || value === "sending") return "preferences";
  if (value === "catalog") return "models";
  if (value === "devices") return "account";
  return value === "preferences" ||
    value === "models" ||
    value === "computers" ||
    value === "space-computers" ||
    value === "general" ||
    value === "vault" ||
    value === "members" ||
    value === "invitations" ||
    value === "notifications" ||
    value === "account"
    ? value
    : null;
}

// What the shell hands the page: its transport, the settings store it shares
// with the shell's Bot panel, the account and the shell lists the handlers
// update, the reads the chat page shares (Vault, Computers), the record-event
// counters, and the dialog's route.
export interface SettingsDeps {
  commands: Commands;
  state: SettingsState;
  setState: StoreSetter<SettingsState>;
  account: Accessor<Account | null>;
  setAccount: (account: Account) => void;
  setComputers: (computers: Computer[]) => void;
  // The shell's shared reader owns the Chat write and returns null when a newer
  // read replaced this one. Tests and standalone callers may omit it.
  readComputers?: () => Promise<Computer[] | null>;
  setProvidersModels: (providers: Provider[], models: Model[]) => void;
  refreshVault: () => Promise<"ready" | "error" | "superseded">;
  peopleEvents: Accessor<number>;
  providerEvents: Accessor<number>;
  computerEvents: Accessor<number>;
  loadMutes: () => Promise<void>;
  // The shell's guarded preference reader/writer: its answers are applied
  // only if no newer change landed while the command ran.
  readInFlightMode: () => Promise<void>;
  writeInFlightMode: (mode: InFlightMode) => Promise<void>;
  open: Accessor<boolean>;
  section: Accessor<SettingsSection | null>;
}

export function createSettings(deps: SettingsDeps) {
  const {
    commands,
    state,
    setState,
    account,
    setAccount,
    setComputers,
    setProvidersModels,
    refreshVault,
  } = deps;

  // Writes the fields one handler names into the settings slice.
  function patch(values: Partial<SettingsState>) {
    setState((draft) => Object.assign(draft, values));
  }

  // Each Settings read owns a request number. A retry or a record event can
  // start another read before the first answer lands; only the newest answer
  // may replace that read's data or status.
  let settingsRequest = 0;
  let computersRequest = 0;
  let catalogReadRequest = 0;
  let catalogRefreshRequest = 0;
  let peopleRequest = 0;
  let providersRequest = 0;
  let policiesRequest = 0;
  let invitationsRequest = 0;
  let invitationWriteRequest = 0;
  onCleanup(() => {
    settingsRequest += 1;
    computersRequest += 1;
    catalogReadRequest += 1;
    catalogRefreshRequest += 1;
    peopleRequest += 1;
    providersRequest += 1;
    policiesRequest += 1;
    invitationsRequest += 1;
    invitationWriteRequest += 1;
  });

  async function refreshComputers(): Promise<void> {
    const request = ++computersRequest;
    const read = deps.readComputers;
    const events = deps.computerEvents();
    patch({ computersStatus: "loading" });
    try {
      const computers = read ? await read() : await commands.command<Computer[]>("computer_list");
      if (request !== computersRequest) return;
      if (computers === null) {
        void refreshComputers();
        return;
      }
      if (!read && events !== deps.computerEvents()) {
        void refreshComputers();
        return;
      }
      if (!read) setComputers(computers);
      patch({ computersStatus: "ready" });
    } catch {
      if (request !== computersRequest) return;
      if (!read && events !== deps.computerEvents()) {
        void refreshComputers();
        return;
      }
      // The shell keeps the last successful list; the section offers Retry.
      patch({ computersStatus: "error" });
    }
  }

  async function refreshCatalogRead(): Promise<boolean> {
    const request = ++catalogReadRequest;
    patch({ catalogLoadStatus: "loading" });
    try {
      const [vendors, catalog] = await Promise.all([
        commands.command<CatalogVendor[]>("catalog_list"),
        commands.command<CatalogStatus>("catalog_status"),
      ]);
      if (request !== catalogReadRequest) return false;
      patch({ vendors, catalog, catalogLoadStatus: "ready" });
      return true;
    } catch {
      if (request !== catalogReadRequest) return false;
      // A failed reread keeps the last known catalog and its freshness.
      patch({ catalogLoadStatus: "error" });
      return false;
    }
  }

  async function refreshSpacePolicies(): Promise<boolean> {
    const request = ++policiesRequest;
    patch({ policiesStatus: "loading" });
    try {
      const space = await commands.command<SpaceSettings>("space_settings");
      if (request !== policiesRequest) return false;
      patch({
        hosted: space.hosted ?? false,
        yourSpacesUrl: space.your_spaces_url ?? null,
        welcomeBot: space.welcome_bot,
        standingWorkPaused: space.standing_work_paused,
        spaceSettingsLoaded: true,
        policiesStatus: "ready",
      });
      return true;
    } catch {
      if (request !== policiesRequest) return false;
      // General owns this status. A refused policy read keeps the last values
      // and never turns another section's successful read into a global error.
      patch({ policiesStatus: "error" });
      return false;
    }
  }

  // General owns its Retry. Only an unknown deployment that resolves Local
  // needs the invitation follow-up; Members keeps its own Users read and Retry.
  async function refreshGeneral(): Promise<boolean> {
    const unknown = state.hosted === null;
    const ready = await refreshSpacePolicies();
    if (ready && unknown && state.hosted === false) await refreshInvitations();
    return ready;
  }

  // Invitations are a Local Admin-only read with their own Retry. A Member or a
  // Hosted Space has no invitation list, so the section stays idle.
  async function refreshInvitations(): Promise<void> {
    const request = ++invitationsRequest;
    if (state.hosted !== false || !account()?.is_admin) {
      patch({ invitations: [], invitationsStatus: "idle" });
      return;
    }
    patch({ invitationsStatus: "loading" });
    try {
      const invitations = await commands.command<Invitation[]>("invitation_list");
      if (request !== invitationsRequest) return;
      patch({ invitations, invitationsStatus: "ready" });
    } catch {
      if (request === invitationsRequest) patch({ invitationsStatus: "error" });
    }
  }

  // Every whole-Vault read goes through the shell's runtime, including record
  // events. The runtime exclusively publishes Vault status; Settings only
  // awaits the read so a newer event's loading state cannot be overwritten.
  async function refreshVaultRead(): Promise<void> {
    await refreshVault();
  }

  async function loadSettings() {
    const request = ++settingsRequest;
    patch({ managing: true, manageError: null });
    // General and the Vault do not belong to the catalog/roster initialization
    // barrier. Start them with the other reads so a slow unrelated list cannot
    // delay their data or Retry state; managing still covers the whole opening.
    const policies = refreshSpacePolicies();
    const users = refreshUsers();
    void refreshVaultRead();
    // Users do not wait for General. Only a confirmed Local Space may read the
    // invitation list, after both the deployment and the reader's role landed.
    const invitations = Promise.all([policies, users]).then(([known]) => {
      if (known && state.hosted === false) return refreshInvitations();
      return Promise.resolve();
    });
    // These reads fail independently: one refused list must not turn another
    // section's successful answer back into an empty or permanent loading row.
    await Promise.all([
      refreshCatalogRead(),
      refreshComputers(),
      refreshProviders(),
      refreshDesktopCapability(),
      policies,
      users,
      invitations,
    ]);
    if (request === settingsRequest) patch({ managing: false });
  }

  function adoptUsers(users: User[]): void {
    const me = account();
    const self = me ? users.find((known) => known.id === me.id) : undefined;
    if (me && self && (me.role !== self.role || me.is_admin !== (self.role !== "member"))) {
      const isAdmin = self.role === "owner" || self.role === "admin";
      setAccount({
        ...me,
        role: self.role,
        is_admin: isAdmin,
      });
      if (!isAdmin) {
        invitationsRequest += 1;
        patch({
          adminComputers: [],
          invitations: [],
          invitationsStatus: "idle",
        });
      }
    }
    patch({ users, usersStatus: "ready" });
  }

  async function readUsers(request: number): Promise<boolean> {
    try {
      const users = await commands.command<User[]>("user_list");
      if (request !== peopleRequest) return false;
      adoptUsers(users);
      return true;
    } catch {
      if (request === peopleRequest) patch({ usersStatus: "error" });
      return false;
    }
  }

  // Members owns a Retry for its list alone. It must not turn that retry into
  // a policy or invitation read, nor publish those companion failures globally.
  async function refreshUsers(): Promise<void> {
    const request = ++peopleRequest;
    patch({ usersStatus: "loading" });
    await readUsers(request);
  }

  async function refreshPeople(readPolicies = true): Promise<void> {
    const request = ++peopleRequest;
    patch({ usersStatus: "loading" });
    const readDeployment = readPolicies && state.hosted === null;
    if (readDeployment) await refreshSpacePolicies();
    if (request !== peopleRequest) return;
    await readUsers(request);
    if (request !== peopleRequest) return;
    // The account's own role may have just changed, so the invitation read
    // follows the role the Users list gave. Each companion read owns its
    // status; a refused Users list does not suppress their independent Retry.
    await Promise.all([
      readPolicies && !readDeployment ? refreshSpacePolicies() : Promise.resolve(),
      readPolicies ? refreshDesktopCapability() : Promise.resolve(),
      state.hosted === false ? refreshInvitations() : Promise.resolve(),
    ]);
  }

  // A section change or a retry can start another read before the first answer
  // lands. Only the newest answer may replace the list or its status.
  let sessionsRequest = 0;
  let sessionsFailure: unknown | null = null;
  onCleanup(() => {
    sessionsRequest += 1;
  });

  async function refreshSessions(): Promise<void> {
    const request = ++sessionsRequest;
    if (state.hosted !== false) {
      const failed = state.manageError === sessionsFailure;
      sessionsFailure = null;
      patch({
        sessions: [],
        sessionsStatus: "idle",
        ...(failed ? { manageError: null } : {}),
      });
      return;
    }
    patch({ sessionsStatus: "loading" });
    try {
      const sessions = await commands.command<Session[]>("session_list");
      if (request !== sessionsRequest) return;
      patch({
        sessions,
        sessionsStatus: "ready",
        // A successful retry clears the failure this read owns, not a newer
        // refusal another Settings command wrote.
        ...(state.manageError === sessionsFailure ? { manageError: null } : {}),
      });
      sessionsFailure = null;
    } catch (reason) {
      if (request !== sessionsRequest) return;
      // A failed read keeps the list the page already shows. A refused session
      // leaves the workspace through the page's own check.
      sessionsFailure = reason;
      patch({ sessionsStatus: "error", manageError: reason });
    }
  }

  async function refreshProviders(): Promise<void> {
    const request = ++providersRequest;
    patch({ providersStatus: "loading" });
    try {
      const [providers, models] = await Promise.all([
        commands.command<Provider[]>("provider_list"),
        commands.command<Model[]>("model_list"),
      ]);
      if (request !== providersRequest) return;
      setProvidersModels(providers, models);
      patch({ providersStatus: "ready" });
    } catch {
      if (request !== providersRequest) return;
      // A failed read keeps the lists the page already shows.
      patch({ providersStatus: "error" });
    }
  }

  async function connectVendor(input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: ProviderProtocol | null;
    thinking: ThinkingLevel | null;
  }): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const args: Record<string, unknown> = { vendor: input.vendor, api_key: input.apiKey };
      if (input.baseUrl) args.base_url = input.baseUrl;
      if (input.protocol) args.protocol = input.protocol;
      if (input.thinking) args.thinking = input.thinking;
      await commands.command<unknown>("provider_connect", args);
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function connectProvider(input: CustomProviderInput): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<unknown>("provider_add", customProviderArguments(input));
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function replaceProviderKey(provider: string, apiKey: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("provider_update", { provider, api_key: apiKey });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function removeProvider(provider: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("provider_remove", { provider });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function refreshProviderModels(provider: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("provider_refresh", { provider });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function makeDefaultModel(model: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("model_default", { model });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function setModelOverrides(model: string, overrides: ModelOverrides): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("model_set", { model, overrides });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function resetModelFields(model: string, fields: ModelOverrideField[]): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("model_reset", { model, fields });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  // Both previews are reads. A failure leaves the last form draft intact and
  // writes no Provider, Model, key, or command-log entry.
  async function previewCatalog(
    vendor: string,
    protocol: ProviderProtocol | null,
  ): Promise<CatalogPreview | null> {
    try {
      return await commands.command<CatalogPreview>("catalog_show", {
        vendor,
        ...(protocol === null ? {} : { protocol }),
      });
    } catch {
      return null;
    }
  }

  async function previewProvider(input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    metadataVendor: string | null;
  }): Promise<ProviderPreviewResult | null> {
    try {
      return await commands.command<ProviderPreviewResult>("provider_preview", {
        base_url: input.baseUrl,
        api_key: input.apiKey,
        protocol: input.protocol,
        discover: true,
        ...(input.metadataVendor === null ? {} : { metadata_vendor: input.metadataVendor }),
      });
    } catch {
      return null;
    }
  }

  async function refreshCatalog(): Promise<boolean> {
    const current = ++catalogRefreshRequest;
    patch({ managing: true, manageError: null });
    try {
      await commands.command<CatalogRefreshResult>("catalog_refresh");
      if (current !== catalogRefreshRequest) return false;
      const read = await refreshCatalogRead();
      if (current !== catalogRefreshRequest) return false;
      patch({ managing: false });
      return read;
    } catch (reason) {
      if (current !== catalogRefreshRequest) return false;
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  function peopleRefusal(reason: unknown, what: "role" | "invitation"): unknown {
    if (reason instanceof ProtocolError && reason.code === "forbidden") {
      return {
        key: what === "role" ? "settings.people.error.role" : "settings.people.error.invitation",
      };
    }
    return reason;
  }

  async function createInvitation(label: string): Promise<CreatedInvitation | null> {
    const write = ++invitationWriteRequest;
    patch({ managing: true, manageError: null });
    try {
      // The labeled create is a newer command; an empty label stays on the
      // command every Space speaks.
      const answer =
        label === ""
          ? await commands.command<CreatedInvitation>("invitation_create")
          : await commands.command<CreatedInvitation>("invitation_create_labeled", {
              label,
            });
      // The list is a follow-up, not part of returning the one-time answer.
      // An older write still asks for the current list, but only the newest
      // write may publish its local answer or management state.
      void refreshInvitations();
      if (write !== invitationWriteRequest) return null;
      if (!account()?.is_admin) {
        patch({ managing: false });
        return null;
      }
      setState((draft) => {
        draft.invitations = [
          answer.invitation,
          ...draft.invitations.filter((known) => known.id !== answer.invitation.id),
        ];
        draft.managing = false;
      });
      return answer;
    } catch (reason) {
      if (write !== invitationWriteRequest) {
        void refreshInvitations();
        return null;
      }
      if (!account()?.is_admin) {
        void refreshInvitations();
        patch({ managing: false });
        return null;
      }
      patch({ manageError: peopleRefusal(reason, "invitation"), managing: false });
      return null;
    }
  }

  async function revokeInvitation(invitation: string): Promise<boolean> {
    const write = ++invitationWriteRequest;
    patch({ managing: true, manageError: null });
    try {
      await commands.command("invitation_revoke", { invitation });
      void refreshInvitations();
      if (write !== invitationWriteRequest) return false;
      if (!account()?.is_admin) {
        patch({ managing: false });
        return false;
      }
      setState((draft) => {
        draft.invitations = draft.invitations.filter((known) => known.id !== invitation);
        draft.managing = false;
      });
      return true;
    } catch (reason) {
      if (write !== invitationWriteRequest) {
        void refreshInvitations();
        return false;
      }
      if (!account()?.is_admin) {
        void refreshInvitations();
        patch({ managing: false });
        return false;
      }
      patch({ manageError: peopleRefusal(reason, "invitation"), managing: false });
      return false;
    }
  }

  async function setUserRole(user: string, role: "admin" | "member"): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const answer = await commands.command<{ user: string; users: User[] }>("user_set_role", {
        user,
        role,
      });
      adoptUsers(answer.users);
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: peopleRefusal(reason, "role"), managing: false });
      return false;
    }
  }

  async function transferSpace(user: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const answer = await commands.command<{ user: string; users: User[] }>("user_transfer", {
        user,
      });
      adoptUsers(answer.users);
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: peopleRefusal(reason, "role"), managing: false });
      return false;
    }
  }

  async function setWelcomeBot(value: boolean): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const answer = await commands.command<SpaceSettings>("space_update", {
        welcome_bot: value,
        standing_work_paused: state.standingWorkPaused,
      });
      patch({
        welcomeBot: answer.welcome_bot,
        standingWorkPaused: answer.standing_work_paused,
        managing: false,
      });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  // Reads how this User's Messages behave while a Run works. The section
  // reads it when it opens, so the rest of the dialog never waits for it.
  async function refreshSendingPreference(): Promise<void> {
    try {
      await deps.readInFlightMode();
    } catch {
      // A failed read keeps the value the page already shows.
    }
  }

  async function setInFlightMode(mode: InFlightMode): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      // The shell arbitrates the answer: a newer streamed change wins.
      await deps.writeInFlightMode(mode);
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function setStandingWorkPaused(value: boolean): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const answer = await commands.command<SpaceSettings>("space_update", {
        welcome_bot: state.welcomeBot,
        standing_work_paused: value,
      });
      patch({
        welcomeBot: answer.welcome_bot,
        standingWorkPaused: answer.standing_work_paused,
        managing: false,
      });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  // Authenticator writes change the caller's flag in the directory. The command
  // answers first; the read that follows keeps every other row current too.
  async function startAuthenticator(): Promise<AuthenticatorStart | null> {
    patch({ managing: true, manageError: null });
    try {
      const answer = await commands.command<AuthenticatorStart>("authenticator_start");
      patch({ managing: false });
      return answer;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return null;
    }
  }

  function authenticatorRefusal(reason: unknown): unknown {
    if (reason instanceof ProtocolError && reason.code === "unauthorized") {
      return { key: "settings.account.authenticator.invalid" };
    }
    if (reason instanceof ProtocolError && reason.code === "rate_limited") {
      return { key: "settings.account.authenticator.tooMany" };
    }
    return reason;
  }

  async function confirmAuthenticator(code: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<{ enabled: boolean }>("authenticator_confirm", { code });
      setState((draft) => {
        draft.users = draft.users.map((known) =>
          known.id === account()?.id ? { ...known, authenticator: true } : known,
        );
      });
      await refreshPeople();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: authenticatorRefusal(reason), managing: false });
      return false;
    }
  }

  async function removeAuthenticator(code: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<{ enabled: boolean }>("authenticator_remove", { code });
      setState((draft) => {
        draft.users = draft.users.map((known) =>
          known.id === account()?.id ? { ...known, authenticator: false } : known,
        );
      });
      await refreshPeople();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: authenticatorRefusal(reason), managing: false });
      return false;
    }
  }

  async function resetAuthenticator(user: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<{ user: string; enabled: boolean }>("authenticator_reset", { user });
      setState((draft) => {
        draft.users = draft.users.map((known) =>
          known.id === user ? { ...known, authenticator: false } : known,
        );
      });
      await refreshPeople();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function revokeSession(session: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("session_revoke", { session });
      await refreshSessions();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  // A create or delete changes the quota; a failed read keeps the last answer,
  // because the command itself already succeeded.
  async function refreshDesktopCapability(): Promise<void> {
    try {
      const capabilities = await commands.command<DesktopCapability>("computer_capabilities");
      patch({ computersCapability: capabilities });
    } catch {
      // The list still shows; the next settings read tries again.
    }
  }

  // The Admin's read-only inventory belongs to Space Computers. A personal
  // Computer write still refreshes both lists, but this read runs only while
  // that section is open. Only the newest request may fill the inventory.
  let adminComputersRequest = 0;
  onCleanup(() => {
    adminComputersRequest += 1;
  });
  const canReadAdminComputers = () =>
    deps.open() && deps.section() === "space-computers" && account()?.is_admin === true;

  async function refreshAdminComputers(): Promise<void> {
    const request = ++adminComputersRequest;
    if (!canReadAdminComputers()) {
      if (!account()?.is_admin) patch({ adminComputers: [], adminComputersStatus: "idle" });
      return;
    }
    patch({ adminComputersStatus: "loading" });
    try {
      const answer = await commands.command<{ computers: AdminComputer[] }>(
        "computer_admin_inventory",
      );
      if (request !== adminComputersRequest || !canReadAdminComputers()) return;
      patch({ adminComputers: answer.computers, adminComputersStatus: "ready" });
    } catch {
      if (request === adminComputersRequest) patch({ adminComputersStatus: "error" });
    }
  }

  // The two lists a Computer change affects: the caller's own list and, while
  // Space Computers is open, the Admin's inventory.
  async function refreshComputerLists(): Promise<void> {
    await Promise.all([refreshComputers(), refreshAdminComputers()]);
  }

  async function changePassword(current: string, next: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("password_change", { current, new: next });
      await refreshSessions();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function resetComputer(computer: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("computer_reset", { computer });
      await refreshComputerLists();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function createComputer(input: {
    name: string;
    sharing: Computer["sharing"];
  }): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<Computer>("computer_create", input);
      await refreshComputerLists();
      await refreshDesktopCapability();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function wakeComputer(computer: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<{ computer: Computer }>("computer_wake", { computer });
      await refreshComputerLists();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function renameComputer(computer: string, name: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<Computer>("computer_rename", { computer, name });
      await refreshComputerLists();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function setDesktopQuotas(perUser: number, perSpace: number): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("space_quotas_update", {
        desktops_per_user: perUser,
        desktops_per_space: perSpace,
      });
      await refreshDesktopCapability();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function stopComputer(computer: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<{ computer: Computer }>("computer_stop", { computer });
      await refreshComputerLists();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function stopAdminComputer(computer: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("computer_admin_stop", { computer });
      await Promise.all([refreshAdminComputers(), refreshDesktopCapability()]);
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function deleteComputer(computer: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("computer_delete", { computer });
      await refreshComputerLists();
      await refreshDesktopCapability();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function shareComputer(computer: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<Computer>("computer_update", {
        computer,
        sharing: "shared",
      });
      await refreshComputerLists();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function addComputer(code: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<Computer>("computer_add", { code });
      await refreshComputerLists();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function approveDevice(code: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("device_approve", { code });
      patch({ managing: false, deviceCode: "" });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  function setDeviceCode(code: string): void {
    patch({ deviceCode: code });
  }

  async function revokeComputer(computer: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("computer_revoke", { computer });
      await refreshComputers();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function removeVaultEntry(entry: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("vault_remove", { entry });
      await refreshVaultRead();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function updateVaultEntry(input: VaultUpdate): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<VaultUpdateResult>("vault_update", input);
      await refreshVaultRead();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function replaceVaultValue(entry: string, value: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<VaultReplaceResult>("vault_replace", { entry, value });
      await refreshVaultRead();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  // The Account section reads the clients signed in as this User when it opens:
  // the list is about sessions, not about the Space's configuration, and it
  // changes whenever another client signs in or out.
  createEffect(
    () => ({
      shown: deps.open() ? (deps.section() ?? "preferences") : null,
      hosted: state.hosted,
    }),
    ({ shown }) => {
      if (shown === "account") void refreshSessions();
    },
  );

  // The Space mute is read when its own section opens, so the rest of the
  // client does not depend on the push endpoint being configured.
  createEffect(
    () => deps.open() && deps.section() === "notifications",
    (shown) => {
      if (shown) void deps.loadMutes();
    },
  );

  // The sending preference belongs to the signed-in User, so its section
  // reads it when it opens.
  createEffect(
    () => deps.open() && (deps.section() === null || deps.section() === "preferences"),
    (shown) => {
      if (shown) void refreshSendingPreference();
    },
  );

  // The dialog reads what it lists when it opens, the way the shell's own
  // openSettings did before the dialog had the handlers.
  createEffect(
    () => deps.open(),
    (open, previous) => {
      if (!open || previous === true) return;
      patch({ manageError: null });
      void loadSettings();
    },
  );

  // Space Computers reads the Admin inventory when it opens, including when
  // the dialog opened on its list and the User then chose that section. The
  // personal Computers section never asks for the Admin inventory.
  createEffect(
    () => deps.open() && deps.section() === "space-computers" && account()?.is_admin === true,
    (shown) => {
      if (shown) void refreshAdminComputers();
    },
  );

  // Another client's Computer change reaches an open Admin inventory, even
  // though the caller's own row list already refreshes in the runtime.
  createEffect(
    () => deps.computerEvents(),
    (count, previous) => {
      if (previous === undefined || count === previous) return;
      if (deps.open() && deps.section() === "space-computers") {
        void refreshAdminComputers();
      }
    },
  );

  // The record's settings events ask the open lists to read again.
  createEffect(
    () => deps.peopleEvents(),
    (count, previous) => {
      if (previous !== undefined && count !== previous) void refreshPeople();
    },
  );
  createEffect(
    () => deps.providerEvents(),
    (count, previous) => {
      if (previous !== undefined && count !== previous) void refreshProviders();
    },
  );

  return {
    loadSettings,
    refreshComputers,
    refreshCatalogRead,
    refreshUsers,
    refreshPeople,
    refreshSpacePolicies,
    refreshGeneral,
    refreshInvitations,
    refreshVaultRead,
    refreshProviders,
    createComputer,
    renameComputer,
    setDesktopQuotas,
    refreshAdminComputers,
    stopAdminComputer,
    wakeComputer,
    stopComputer,
    deleteComputer,
    shareComputer,
    resetComputer,
    addComputer,
    revokeComputer,
    approveDevice,
    setDeviceCode,
    connectVendor,
    connectProvider,
    replaceProviderKey,
    removeProvider,
    refreshProviderModels,
    makeDefaultModel,
    setModelOverrides,
    resetModelFields,
    previewCatalog,
    previewProvider,
    refreshCatalog,
    createInvitation,
    revokeInvitation,
    setUserRole,
    transferSpace,
    setWelcomeBot,
    setStandingWorkPaused,
    refreshSendingPreference,
    setInFlightMode,
    startAuthenticator,
    confirmAuthenticator,
    removeAuthenticator,
    resetAuthenticator,
    revokeSession,
    refreshSessions,
    removeVaultEntry,
    updateVaultEntry,
    replaceVaultValue,
    changePassword,
  };
}
