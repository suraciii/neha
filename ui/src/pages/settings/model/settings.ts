// The settings page's model: the reads and commands the dialog runs for the
// Space's Providers, Models, Computers, Vault, People, Devices, catalog and
// account, and the record events that ask it to read again. The shell owns the
// dialog's route, its phone history and the session's sign-out; the page owns
// everything the dialog does.
import type { Accessor, StoreSetter } from "solid-js";
import { createEffect, onCleanup, untrack } from "solid-js";
import type {
  Account,
  ApprovalMode,
  CatalogPreview,
  CatalogRefreshResult,
  CatalogStatus,
  CatalogVendor,
  Computer,
  CreatedSpaceInvitation,
  DepartureImpact,
  InFlightMode,
  MemberQuotaMode,
  Model,
  ModelDeclaration,
  ModelOverrideField,
  ModelOverrides,
  ModelSetEnabledResult,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTest,
  ProviderTestResult,
  QuotaStatusResult,
  SpaceMember,
  SpaceQuotaGetResult,
  SpaceSettings,
  ThinkingLevel,
  UsagePeriod,
  UsageSummaryResult,
  User,
} from "@/shared/api";
import {
  ApiError,
  api,
  type Commands,
  deploymentFromSpaceSettings,
  ProtocolError,
} from "@/shared/api";
import { messageFor, providerWriteError } from "@/shared/lib/errors";
import { uuidv7 } from "@/shared/lib/uuid";
import { type CustomProviderInput, customProviderArguments } from "@/shared/ui/ProviderConnectForm";
import { createPreferencesSection } from "./sections/preferences";
import { createSessionSection } from "./sections/session";
import { createVaultSection } from "./sections/vault";
import type { AdminComputer, DesktopCapability, SettingsState } from "./store";

// The fields one Provider dialog may change. The key travels separately,
// because the Space stores it through its own command.
export interface ProviderEditChanges {
  name?: string;
  base_url?: string;
  protocol?: ProviderProtocol;
  metadata_vendor?: string | null;
  api_key?: string;
}

// What a Provider dialog save reports: success, or the sentence the dialog
// keeps open beside its fields.
export interface ProviderEditOutcome {
  ok: boolean;
  message: string | null;
}

// One incremental Model-list edit of a custom Provider.
export interface ProviderModelsChange {
  add_models?: ModelDeclaration[];
  remove_models?: string[];
}

// What the Settings dialog lists: the Providers, the Models, the Computers, the
// Vault, the People, the Devices, the catalog, the reader's own account, or the
// theme this browser draws. The dialog shows one list of sections, and the
// chosen section beside it.
export type SettingsSection =
  | "preferences"
  | "usage"
  | "models"
  // A legacy phone history entry opened the old Personal Models pane. The
  // workbench now owns both scopes, so this name survives only to select the
  // Personal scope on the way in; it is never a navigation row.
  | "personal-models"
  | "space-usage"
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
  if (value === "personal-models") return "personal-models";
  if (value === "devices") return "account";
  return value === "preferences" ||
    value === "usage" ||
    value === "models" ||
    value === "space-usage" ||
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
  readApprovalMode: () => Promise<void>;
  writeApprovalMode: (mode: ApprovalMode) => Promise<void>;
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
  let myUsageRequest = 0;
  let spaceUsageRequest = 0;
  let spaceQuotaRequest = 0;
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
    myUsageRequest += 1;
    spaceUsageRequest += 1;
    spaceQuotaRequest += 1;
  });

  async function refreshComputers(): Promise<void> {
    const request = ++computersRequest;
    const read = deps.readComputers;
    const events = untrack(deps.computerEvents);
    patch({ computersStatus: "loading" });
    try {
      const computers = read ? await read() : await commands.command<Computer[]>("computer_list");
      if (request !== computersRequest) return;
      if (computers === null) {
        void refreshComputers();
        return;
      }
      if (!read && events !== untrack(deps.computerEvents)) {
        void refreshComputers();
        return;
      }
      if (!read) setComputers(computers);
      patch({ computersStatus: "ready" });
    } catch {
      if (request !== computersRequest) return;
      if (!read && events !== untrack(deps.computerEvents)) {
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
      // A Subdomain Space cannot reach the deployment root's Host API; its own
      // settings answer the root origin, so derive the deployment from them.
      const derived = deploymentFromSpaceSettings(space, location.origin);
      const deployment =
        derived.address_mode === "subdomain" ? derived : await api.deploymentConfig();
      if (request !== policiesRequest) return false;
      patch({
        deployment,
        yourSpacesUrl:
          deployment.address_mode === "subdomain"
            ? `${deployment.root_origin.replace(/\/$/, "")}/your-spaces`
            : null,
        accountUrl:
          deployment.address_mode === "subdomain"
            ? `${deployment.root_origin.replace(/\/$/, "")}/account`
            : null,
        welcomeBot: space.welcome_bot,
        standingWorkPaused: space.standing_work_paused,
        allowPersonalProviders: space.allow_personal_providers ?? true,
        spaceSettingsLoaded: true,
        policiesStatus: "ready",
      });
      // The level belongs to the default Model, so it is read against the
      // Model list rather than from this policy answer alone.
      void refreshDefaultThinking();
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
    const unknown = state.deployment === null;
    const ready = await refreshSpacePolicies();
    if (ready && unknown) await refreshInvitations();
    return ready;
  }

  // Invitations belong to this Space in every Deployment. A Member has no
  // invitation list, so the section stays idle for that reader.
  async function refreshInvitations(): Promise<void> {
    const request = ++invitationsRequest;
    if (!account()?.is_admin) {
      patch({ invitations: [], invitationsStatus: "idle" });
      return;
    }
    patch({ invitationsStatus: "loading" });
    try {
      const invitations = await api.spaceInvitations();
      if (request !== invitationsRequest) return;
      patch({ invitations, invitationsStatus: "ready" });
    } catch {
      if (request === invitationsRequest) patch({ invitationsStatus: "error" });
    }
  }

  async function loadSettings() {
    const request = ++settingsRequest;
    patch({ managing: true, manageError: null });
    // General and the Vault do not belong to the catalog/roster initialization
    // barrier. Start them with the other reads so a slow unrelated list cannot
    // delay their data or Retry state; managing still covers the whole opening.
    const policies = refreshSpacePolicies();
    const users = refreshUsers();
    void vault.refreshVaultRead();
    // Users do not wait for General. The invitation read follows the role the
    // member list supplied.
    const invitations = Promise.all([policies, users]).then(([known]) => {
      if (known) return refreshInvitations();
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

  function adoptMembers(members: SpaceMember[]): void {
    const users: User[] = members.map((member) => ({
      id: member.local_user_id,
      display_name: member.display_name,
      role: member.role,
      authenticator: member.has_authenticator,
    }));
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
    patch({ members, users, usersStatus: "ready" });
  }

  function adoptUserAnswer(users: User[]): void {
    const me = account();
    const self = me ? users.find((known) => known.id === me.id) : undefined;
    if (me && self) {
      setAccount({
        ...me,
        role: self.role,
        is_admin: self.role === "owner" || self.role === "admin",
      });
    }
    setState((draft) => {
      draft.users = users;
      draft.members = draft.members.map((member) => {
        const known = users.find((user) => user.id === member.local_user_id);
        return known
          ? {
              ...member,
              display_name: known.display_name,
              role: known.role,
              has_authenticator: known.authenticator,
            }
          : member;
      });
    });
  }

  async function readUsers(request: number): Promise<boolean> {
    try {
      const members = await api.spaceMembers();
      if (request !== peopleRequest) return false;
      adoptMembers(members);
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
    const readDeployment = readPolicies && untrack(() => state.deployment) === null;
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
      account()?.is_admin ? refreshInvitations() : Promise.resolve(),
    ]);
  }

  const vault = createVaultSection({ commands, patch, refreshVault });
  const preferences = createPreferencesSection({
    commands,
    patch,
    state,
    // Read through deps at call time, as the closures here always did, so a
    // caller that replaces either function after this model was built is heard.
    readInFlightMode: () => deps.readInFlightMode(),
    writeInFlightMode: (mode) => deps.writeInFlightMode(mode),
    readApprovalMode: () => deps.readApprovalMode(),
    writeApprovalMode: (mode) => deps.writeApprovalMode(mode),
  });
  const session = createSessionSection({
    commands,
    patch,
    state,
    setState,
    account,
    refreshPeople,
  });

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
      // The default thinking resolves against the default Model this read may
      // have changed, so the summary card's level is read with it.
      void refreshDefaultThinking();
    } catch {
      if (request !== providersRequest) return;
      // A failed read keeps the lists the page already shows.
      patch({ providersStatus: "error" });
    }
  }

  // The level a Bot that follows the Space default runs at. A default Model
  // change or a Provider refresh can move it; a failed read keeps the last
  // answer and never makes the Model section look broken.
  let defaultThinkingRequest = 0;
  async function refreshDefaultThinking(): Promise<void> {
    const request = ++defaultThinkingRequest;
    try {
      const space = await commands.command<SpaceSettings>("space_settings");
      if (request !== defaultThinkingRequest) return;
      patch({ defaultThinking: space.default_thinking ?? null });
    } catch {
      if (request !== defaultThinkingRequest) return;
      // A level that cannot be read is left out rather than shown stale: the
      // summary still names the Model.
      patch({ defaultThinking: null });
    }
  }

  async function connectVendor(input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: ProviderProtocol | null;
    thinking: ThinkingLevel | null;
    personal?: boolean;
  }): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const args: Record<string, unknown> = { vendor: input.vendor, api_key: input.apiKey };
      if (input.baseUrl) args.base_url = input.baseUrl;
      if (input.protocol) args.protocol = input.protocol;
      if (input.thinking) args.thinking = input.thinking;
      if (input.personal) args.personal = true;
      const added = await commands.command<{ default_model?: string | null }>(
        "provider_connect",
        args,
      );
      await refreshProviders();
      patch({ managing: false, lastProviderDefault: added?.default_model ?? null });
      return true;
    } catch (reason) {
      patch({ manageError: providerWriteError(reason), managing: false });
      return false;
    }
  }

  async function connectProvider(input: CustomProviderInput): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const added = await commands.command<{ default_model?: string | null }>(
        "provider_add",
        customProviderArguments(input),
      );
      await refreshProviders();
      patch({ managing: false, lastProviderDefault: added?.default_model ?? null });
      return true;
    } catch (reason) {
      patch({ manageError: providerWriteError(reason), managing: false });
      return false;
    }
  }

  async function editProvider(
    provider: string,
    changes: {
      name?: string;
      enabled?: boolean;
      base_url?: string;
      protocol?: ProviderProtocol;
      metadata_vendor?: string | null;
      add_models?: ModelDeclaration[];
      remove_models?: string[];
    },
  ): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("provider_edit", { provider, ...changes });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: providerWriteError(reason), managing: false });
      return false;
    }
  }

  // Saves the one dialog that owns a Provider's own fields. The fields travel
  // as one `provider_edit`; a replacement key follows as `provider_update`, so
  // a key is never sent in a call that changes nothing else. A failure leaves
  // the dialog open with the Space's sentence.
  async function saveProviderEdit(
    provider: string,
    changes: ProviderEditChanges,
  ): Promise<ProviderEditOutcome> {
    patch({ managing: true, manageError: null });
    try {
      const fields: Record<string, unknown> = {};
      if (changes.name !== undefined) fields.name = changes.name;
      if (changes.base_url !== undefined) fields.base_url = changes.base_url;
      if (changes.protocol !== undefined) fields.protocol = changes.protocol;
      if (changes.metadata_vendor !== undefined) fields.metadata_vendor = changes.metadata_vendor;
      if (Object.keys(fields).length > 0) {
        await commands.command("provider_edit", { provider, ...fields });
      }
      const apiKey = changes.api_key ?? "";
      if (apiKey.trim() !== "") {
        await commands.command("provider_update", { provider, api_key: apiKey });
      }
      await refreshProviders();
      patch({ managing: false });
      return { ok: true, message: null };
    } catch (reason) {
      const failure = providerWriteError(reason);
      patch({ manageError: failure, managing: false });
      return { ok: false, message: messageFor(failure) };
    }
  }

  // Adds or removes Models through the same Provider edit command the dialog
  // uses, and names the Space's refusal for the card that asked.
  async function changeProviderModels(
    provider: string,
    changes: ProviderModelsChange,
  ): Promise<string | null> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("provider_edit", { provider, ...changes });
      await refreshProviders();
      patch({ managing: false });
      return null;
    } catch (reason) {
      const failure = providerWriteError(reason);
      patch({ manageError: failure, managing: false });
      return messageFor(failure);
    }
  }

  // Tests one stored or ad-hoc connection. A test is a read: it never writes
  // the dialog's error or holds the whole Settings pane busy, and the form that
  // asked owns the answer's words.
  async function testProvider(input: ProviderTest): Promise<ProviderTestResult> {
    try {
      return await commands.command<ProviderTestResult>("provider_test", input);
    } catch (reason) {
      return { ok: false, latency_ms: 0, error_kind: "other", message: messageFor(reason) };
    }
  }

  // Enables or disables several Models in one command. The answer names the
  // effective default the Space kept enabled, which the card explains.
  async function setProviderModelsEnabled(
    provider: string,
    models: string[],
    enabled: boolean,
  ): Promise<ModelSetEnabledResult | null> {
    patch({ managing: true, manageError: null });
    try {
      const result = await commands.command<ModelSetEnabledResult>("model_set_enabled", {
        provider,
        models,
        enabled,
      });
      await refreshProviders();
      patch({ managing: false });
      return result;
    } catch (reason) {
      patch({ manageError: providerWriteError(reason), managing: false });
      return null;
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
    if (
      (reason instanceof ProtocolError || reason instanceof ApiError) &&
      reason.code === "forbidden"
    ) {
      return {
        key: what === "role" ? "settings.people.error.role" : "settings.people.error.invitation",
      };
    }
    return reason;
  }

  let invitationRequest: { label: string; maxUses: number; id: string } | null = null;

  async function createInvitation(
    label: string,
    maxUses = 1,
  ): Promise<CreatedSpaceInvitation | null> {
    const write = ++invitationWriteRequest;
    patch({ managing: true, manageError: null });
    try {
      if (invitationRequest?.label !== label || invitationRequest.maxUses !== maxUses) {
        invitationRequest = {
          label,
          maxUses,
          id: typeof crypto.randomUUID === "function" ? crypto.randomUUID() : uuidv7(),
        };
      }
      const requestId = invitationRequest.id;
      const answer = await api.createSpaceInvitation(label, requestId, maxUses);
      // The list is a follow-up, not part of returning the one-time answer.
      // An older write still asks for the current list, but only the newest
      // write may publish its local answer or management state.
      void refreshInvitations();
      if (write !== invitationWriteRequest) return null;
      if (invitationRequest?.id === requestId) invitationRequest = null;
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
      await api.revokeSpaceInvitation(invitation);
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
      adoptUserAnswer(answer.users);
      await refreshUsers();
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
      adoptUserAnswer(answer.users);
      await refreshUsers();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: peopleRefusal(reason, "role"), managing: false });
      return false;
    }
  }

  async function resetAuthenticator(localUserId: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await api.resetMemberAuthenticator(localUserId);
      await refreshUsers();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function memberRemoveImpact(localUserId: string): Promise<DepartureImpact | null> {
    patch({ managing: true, manageError: null });
    try {
      return await api.memberRemoveImpact(localUserId);
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return null;
    } finally {
      patch({ managing: false });
    }
  }

  async function removeMember(localUserId: string): Promise<"removed" | "cleanup_pending" | false> {
    patch({ managing: true, manageError: null });
    try {
      await api.removeMember(localUserId);
      await refreshUsers();
      patch({ managing: false });
      return "removed";
    } catch (reason) {
      if (
        reason instanceof ApiError &&
        reason.status === 503 &&
        reason.code === "cleanup_pending"
      ) {
        await refreshUsers();
        patch({ managing: false });
        return "cleanup_pending";
      }
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function leaveImpact(): Promise<DepartureImpact | null> {
    patch({ managing: true, manageError: null });
    try {
      return await api.leaveImpact();
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return null;
    } finally {
      patch({ managing: false });
    }
  }

  async function leaveSpace(): Promise<"left" | "cleanup_pending" | false> {
    patch({ managing: true, manageError: null });
    try {
      await api.leaveSpace();
      patch({ managing: false });
      return "left";
    } catch (reason) {
      if (
        reason instanceof ApiError &&
        reason.status === 503 &&
        reason.code === "cleanup_pending"
      ) {
        patch({ managing: false });
        return "cleanup_pending";
      }
      patch({ manageError: reason, managing: false });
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
        allowPersonalProviders: answer.allow_personal_providers ?? state.allowPersonalProviders,
        managing: false,
      });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function refreshQuotaStatus(): Promise<void> {
    try {
      const status = await commands.command<QuotaStatusResult>("quota_status");
      patch({ quotaStatus: status });
    } catch {
      // Optional lightweight read; older Spaces or offline sockets skip silently.
    }
  }

  async function refreshMyUsage(period?: UsagePeriod): Promise<void> {
    const request = ++myUsageRequest;
    const activePeriod = period ?? state.usagePeriod;
    patch({ usagePeriod: activePeriod, myUsageStatus: "loading" });
    try {
      const summary = await commands.command<UsageSummaryResult>("usage_summary", {
        scope: "me",
        period: activePeriod,
      });
      if (request !== myUsageRequest) return;
      patch({ myUsage: summary, myUsageStatus: "ready" });
    } catch {
      if (request === myUsageRequest) patch({ myUsageStatus: "error" });
    }
  }

  async function refreshSpaceUsage(period?: UsagePeriod): Promise<void> {
    const request = ++spaceUsageRequest;
    if (!account()?.is_admin) {
      patch({ spaceUsage: null, spaceUsageStatus: "idle" });
      return;
    }
    const activePeriod = period ?? state.spaceUsagePeriod;
    patch({ spaceUsagePeriod: activePeriod, spaceUsageStatus: "loading" });
    try {
      const summary = await commands.command<UsageSummaryResult>("usage_summary", {
        scope: "space",
        period: activePeriod,
      });
      if (request !== spaceUsageRequest) return;
      patch({ spaceUsage: summary, spaceUsageStatus: "ready" });
    } catch {
      if (request === spaceUsageRequest) patch({ spaceUsageStatus: "error" });
    }
  }

  async function refreshSpaceQuota(): Promise<void> {
    const request = ++spaceQuotaRequest;
    if (!account()?.is_admin) {
      patch({ spaceQuota: null, spaceQuotaStatus: "idle" });
      return;
    }
    patch({ spaceQuotaStatus: "loading" });
    try {
      const quota = await commands.command<SpaceQuotaGetResult>("space_quota_get");
      if (request !== spaceQuotaRequest) return;
      patch({ spaceQuota: quota, spaceQuotaStatus: "ready" });
    } catch {
      if (request === spaceQuotaRequest) patch({ spaceQuotaStatus: "error" });
    }
  }

  async function setSpaceQuotaDefault(limitMicroUsd: number | null): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const quota = await commands.command<SpaceQuotaGetResult>("space_quota_default_set", {
        monthly_limit_micro_usd: limitMicroUsd,
      });
      patch({ spaceQuota: quota, spaceQuotaStatus: "ready", managing: false });
      void refreshSpaceUsage();
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function setSpaceQuotaMember(
    user: string,
    mode: MemberQuotaMode,
    limitMicroUsd: number | null,
  ): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const quota = await commands.command<SpaceQuotaGetResult>("space_quota_member_set", {
        user,
        mode,
        ...(mode === "custom" ? { monthly_limit_micro_usd: limitMicroUsd ?? 0 } : {}),
      });
      patch({ spaceQuota: quota, spaceQuotaStatus: "ready", managing: false });
      void refreshSpaceUsage();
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
    if (!untrack(canReadAdminComputers)) {
      if (!untrack(account)?.is_admin) patch({ adminComputers: [], adminComputersStatus: "idle" });
      return;
    }
    patch({ adminComputersStatus: "loading" });
    try {
      const answer = await commands.command<{ computers: AdminComputer[] }>(
        "computer_admin_inventory",
      );
      if (request !== adminComputersRequest || !untrack(canReadAdminComputers)) return;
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

  // The Account section reads the clients signed in as this User when it opens:
  // the list is about sessions, not about the Space's configuration, and it
  // changes whenever another client signs in or out.
  createEffect(
    () => ({
      shown: deps.open() ? (deps.section() ?? "preferences") : null,
      // The section reads Sessions only where Account security renders inline,
      // so the mode belongs to the effect's tracked input.
      inline: state.deployment?.address_mode === "single_origin",
    }),
    ({ shown, inline }) => {
      if (shown === "account" && inline) {
        void session.refreshSessions();
      }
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
      if (shown) void preferences.refreshPreferences();
    },
  );

  // Invitations read when their own section opens, so another Admin's create or
  // revoke is in the list the first time this reader opens it.
  createEffect(
    () => deps.open() && deps.section() === "invitations",
    (shown) => {
      if (shown) void refreshInvitations();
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

  createEffect(
    () => deps.open() && deps.section() === "usage",
    (shown) => {
      if (shown) void refreshMyUsage();
    },
  );

  createEffect(
    () => deps.open() && deps.section() === "space-usage" && account()?.is_admin === true,
    (shown) => {
      if (shown) {
        void refreshSpaceUsage();
        void refreshSpaceQuota();
      }
    },
  );

  createEffect(
    () => deps.open() && (deps.section() === "models" || deps.section() === "personal-models"),
    (shown) => {
      if (shown) void refreshQuotaStatus();
    },
  );

  // Another client's Computer change reaches an open Admin inventory, even
  // though the caller's own row list already refreshes in the runtime.
  createEffect(
    () => deps.computerEvents(),
    (count, previous) => {
      if (previous === undefined || count === previous) return;
      if (untrack(() => deps.open() && deps.section() === "space-computers")) {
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
    refreshVaultRead: vault.refreshVaultRead,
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
    connectVendor,
    connectProvider,
    editProvider,
    saveProviderEdit,
    changeProviderModels,
    testProvider,
    setProviderModelsEnabled,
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
    setStandingWorkPaused: preferences.setStandingWorkPaused,
    setAllowPersonalProviders: preferences.setAllowPersonalProviders,
    refreshQuotaStatus,
    refreshMyUsage,
    refreshSpaceUsage,
    refreshSpaceQuota,
    setSpaceQuotaDefault,
    setSpaceQuotaMember,
    refreshPreferences: preferences.refreshPreferences,
    setInFlightMode: preferences.setInFlightMode,
    setApprovalMode: preferences.setApprovalMode,
    startAuthenticator: session.startAuthenticator,
    confirmAuthenticator: session.confirmAuthenticator,
    removeAuthenticator: session.removeAuthenticator,
    resetAuthenticator,
    memberRemoveImpact,
    removeMember,
    leaveImpact,
    leaveSpace,
    revokeSession: session.revokeSession,
    refreshSessions: session.refreshSessions,
    removeVaultEntry: vault.removeVaultEntry,
    updateVaultEntry: vault.updateVaultEntry,
    replaceVaultValue: vault.replaceVaultValue,
    changePassword: session.changePassword,
  };
}
