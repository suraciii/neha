// The settings page's model: the reads and commands the dialog runs for the
// Space's Providers, Models, Computers, Vault, People, Devices, catalog and
// account, and the record events that ask it to read again. The shell owns the
// dialog's route, its phone history and the session's sign-out; the page owns
// everything the dialog does.
import type { Accessor, StoreSetter } from "solid-js";
import { createEffect, onCleanup, untrack } from "solid-js";
import type {
  Account,
  CatalogPreview,
  CatalogRefreshResult,
  CatalogStatus,
  CatalogVendor,
  Computer,
  CreatedInvitation,
  InFlightMode,
  Invitation,
  MemberQuotaMode,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  QuotaStatusResult,
  SpaceQuotaGetResult,
  SpaceSettings,
  ThinkingLevel,
  UsagePeriod,
  UsageSummaryResult,
  User,
} from "@/shared/api";
import { ApiError, type Commands, ProtocolError } from "@/shared/api";
import { providerWriteError } from "@/shared/lib/errors";
import { type CustomProviderInput, customProviderArguments } from "@/shared/ui/ProviderConnectForm";
import { createPreferencesSection } from "./sections/preferences";
import { createSessionSection } from "./sections/session";
import { createVaultSection } from "./sections/vault";
import type {
  AdminComputer,
  CreatedInvitationAnswer,
  DepartureImpact,
  DesktopCapability,
  DirectoryMember,
  SettingsState,
  SpaceInvitation,
} from "./store";

// What the Settings dialog lists: the Providers, the Models, the Computers, the
// Vault, the People, the Devices, the catalog, the reader's own account, or the
// theme this browser draws. The dialog shows one list of sections, and the
// chosen section beside it.
export type SettingsSection =
  | "preferences"
  | "usage"
  | "personal-models"
  | "models"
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
  if (value === "devices") return "account";
  return value === "preferences" ||
    value === "usage" ||
    value === "personal-models" ||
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

  // A Hosted Space's Members and invitations live in the Control Plane, so its
  // Settings reads and writes reach the Space's own `/api/space/*` directory
  // rather than a Record command. A Local Space never calls these.
  async function directoryRequest<T>(
    method: "GET" | "POST",
    path: string,
    body?: unknown,
  ): Promise<T> {
    const response = await fetch(path, {
      method,
      credentials: "same-origin",
      headers: { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!response.ok) {
      let refusal: { code?: string; message?: string } = {};
      try {
        refusal = (await response.json()) as { code?: string; message?: string };
      } catch {
        // A refusal without a body still carries its status.
      }
      throw new ApiError(
        response.status,
        refusal.code ?? "http_error",
        refusal.message ?? `Request failed (${response.status})`,
      );
    }
    if (response.status === 204) return undefined as T;
    return (await response.json()) as T;
  }

  // A directory timestamp is Unix microseconds; the Record's own invitation
  // times are ISO strings, so map one to the other before the list renders.
  function timestampText(micros: unknown): string | null {
    if (typeof micros !== "number" || !Number.isSafeInteger(micros) || micros < 0) return null;
    const date = new Date(Math.floor(micros / 1_000));
    return Number.isNaN(date.getTime()) ? null : date.toISOString();
  }

  function parseDirectoryMembers(value: unknown): DirectoryMember[] | null {
    if (!Array.isArray(value)) return null;
    const members: DirectoryMember[] = [];
    for (const entry of value) {
      if (!entry || typeof entry !== "object") return null;
      const member = entry as Record<string, unknown>;
      const role = member.role;
      if (
        typeof member.local_user_id !== "string" ||
        typeof member.display_name !== "string" ||
        (role !== "owner" && role !== "admin" && role !== "member") ||
        typeof member.is_owner !== "boolean" ||
        typeof member.is_operator !== "boolean" ||
        typeof member.has_authenticator !== "boolean"
      ) {
        return null;
      }
      members.push({
        local_user_id: member.local_user_id,
        display_name: member.display_name,
        email: typeof member.email === "string" ? member.email : null,
        username: typeof member.username === "string" ? member.username : null,
        role,
        is_owner: member.is_owner,
        is_operator: member.is_operator,
        has_authenticator: member.has_authenticator,
      });
    }
    return members;
  }

  function parseDirectoryInvitation(value: unknown): SpaceInvitation | null {
    if (!value || typeof value !== "object") return null;
    const invitation = value as Record<string, unknown>;
    const createdAt = timestampText(invitation.created_at);
    const expiresAt = timestampText(invitation.expires_at);
    if (typeof invitation.id !== "string" || createdAt === null || expiresAt === null) return null;
    const status =
      invitation.status === "pending" ||
      invitation.status === "used" ||
      invitation.status === "expired" ||
      invitation.status === "revoked"
        ? invitation.status
        : undefined;
    return {
      id: invitation.id,
      label: typeof invitation.label === "string" ? invitation.label : "",
      created_at: createdAt,
      expires_at: expiresAt,
      ...(status === undefined ? {} : { status }),
    };
  }

  function parseDirectoryInvitations(value: unknown): SpaceInvitation[] | null {
    if (!Array.isArray(value)) return null;
    const invitations: SpaceInvitation[] = [];
    for (const entry of value) {
      const invitation = parseDirectoryInvitation(entry);
      if (invitation === null) return null;
      // The directory lists history; this view admits only links that still
      // work. A revoked/used/expired row must never offer a copy or a revoke.
      // A Hosted row must state that it is pending; an unknown or missing state
      // is never allowed to become a copy/revoke target.
      if (invitation.status !== "pending") continue;
      invitations.push(invitation);
    }
    return invitations;
  }

  // The six counts a removal preview names; a refused or malformed answer keeps
  // the dialog from claiming what will happen.
  function parseDepartureImpact(value: unknown): DepartureImpact | null {
    if (!value || typeof value !== "object") return null;
    const answer = value as Record<string, unknown>;
    const impact: DepartureImpact = {
      owned_bots: 0,
      shared_bots: 0,
      affected_other_standing_work: 0,
      shared_pages_to_archive: 0,
      private_pages_deleted: 0,
      groups_needing_successor: 0,
    };
    for (const key of Object.keys(impact) as (keyof DepartureImpact)[]) {
      const count = answer[key];
      if (typeof count !== "number" || !Number.isSafeInteger(count) || count < 0) return null;
      impact[key] = count;
    }
    return impact;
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
      if (request !== policiesRequest) return false;
      patch({
        hosted: space.hosted ?? false,
        yourSpacesUrl: space.your_spaces_url ?? null,
        welcomeBot: space.welcome_bot,
        standingWorkPaused: space.standing_work_paused,
        allowPersonalProviders: space.allow_personal_providers ?? true,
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

  // General owns its Retry. An unknown deployment that resolves either way
  // needs the invitation follow-up; Members keeps its own Users read and Retry.
  async function refreshGeneral(): Promise<boolean> {
    const unknown = state.hosted === null;
    const ready = await refreshSpacePolicies();
    if (ready && unknown && state.hosted === true) {
      // Members were read through the Local Record while the deployment was
      // unknown; a Hosted Space's roster comes from its directory.
      await Promise.all([refreshInvitations(), refreshPeople(false)]);
    } else if (ready && unknown && state.hosted === false) {
      await refreshInvitations();
    }
    return ready;
  }

  // Invitations are an Owner or Admin read with their own Retry, in every
  // Deployment: a Hosted Space reads its Control Plane directory.
  async function refreshInvitations(): Promise<void> {
    const request = ++invitationsRequest;
    if (state.hosted === null || !account()?.is_admin) {
      patch({ invitations: [], invitationsStatus: "idle" });
      return;
    }
    patch({ invitationsStatus: "loading" });
    try {
      const invitations =
        state.hosted === true
          ? await readDirectoryInvitations()
          : await commands.command<Invitation[]>("invitation_list");
      if (request !== invitationsRequest) return;
      patch({ invitations, invitationsStatus: "ready" });
    } catch {
      if (request === invitationsRequest) patch({ invitationsStatus: "error" });
    }
  }

  async function readDirectoryInvitations(): Promise<SpaceInvitation[]> {
    const invitations = parseDirectoryInvitations(
      await directoryRequest<unknown>("GET", "/api/space/invitations"),
    );
    if (invitations === null) throw new ApiError(502, "invalid_answer", "invalid invitation list");
    return invitations;
  }

  async function loadSettings() {
    const request = ++settingsRequest;
    patch({ managing: true, manageError: null });
    // General and the Vault do not belong to the catalog/roster initialization
    // barrier. Start them with the other reads so a slow unrelated list cannot
    // delay their data or Retry state; managing still covers the whole opening.
    const policies = refreshSpacePolicies();
    // The deployment decides where the People read goes, so it follows the
    // policy answer while the other lists keep their own start.
    const users = (async () => {
      await policies;
      return refreshUsers();
    })();
    void vault.refreshVaultRead();
    // Users do not wait for General. Only a confirmed deployment may read the
    // invitation list, after both the deployment and the reader's role landed.
    const invitations = Promise.all([policies, users]).then(([known]) => {
      if (known && state.hosted !== null) return refreshInvitations();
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

  // The signed-in User's own role may have changed in the list just read; the
  // Account the shell holds follows it, and a demotion stops reading an
  // Admin's invitation list.
  function adoptSelfRole(users: Pick<User, "id" | "role">[]): void {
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
  }

  function adoptUsers(users: User[]): void {
    adoptSelfRole(users);
    patch({ users, usersStatus: "ready" });
  }

  // A Hosted Space reads its Members from the Control Plane directory, which
  // carries the sign-in identity, Operator flag, and Authenticator state the
  // Record's own User list cannot.
  async function readDirectoryUsers(request: number): Promise<boolean> {
    try {
      const members = parseDirectoryMembers(
        await directoryRequest<unknown>("GET", "/api/space/members"),
      );
      if (request !== peopleRequest) return false;
      if (members === null) throw new ApiError(502, "invalid_answer", "invalid member list");
      adoptSelfRole(members.map((member) => ({ id: member.local_user_id, role: member.role })));
      patch({
        directoryMembers: members,
        users: members.map((member) => ({
          id: member.local_user_id,
          display_name: member.display_name,
          role: member.role,
          authenticator: member.has_authenticator,
        })),
        usersStatus: "ready",
      });
      return true;
    } catch {
      if (request === peopleRequest) patch({ usersStatus: "error" });
      return false;
    }
  }

  async function readUsers(request: number): Promise<boolean> {
    if (untrack(() => state.hosted) === true) return readDirectoryUsers(request);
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
    const readDeployment = readPolicies && untrack(() => state.hosted) === null;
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
      state.hosted !== null ? refreshInvitations() : Promise.resolve(),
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
    personal?: boolean;
  }): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      const args: Record<string, unknown> = { vendor: input.vendor, api_key: input.apiKey };
      if (input.baseUrl) args.base_url = input.baseUrl;
      if (input.protocol) args.protocol = input.protocol;
      if (input.thinking) args.thinking = input.thinking;
      if (input.personal) args.personal = true;
      await commands.command<unknown>("provider_connect", args);
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: providerWriteError(reason), managing: false });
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
      patch({ manageError: providerWriteError(reason), managing: false });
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
      patch({ manageError: providerWriteError(reason), managing: false });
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

  async function createInvitation(label: string): Promise<CreatedInvitationAnswer | null> {
    if (untrack(() => state.hosted) === true) return createDirectoryInvitation(label);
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

  // A Hosted Space's directory makes the invitation and returns the
  // root-origin link once; it has no Record secret to turn into a link.
  async function createDirectoryInvitation(label: string): Promise<CreatedInvitationAnswer | null> {
    const write = ++invitationWriteRequest;
    patch({ managing: true, manageError: null });
    try {
      const answer = await directoryRequest<unknown>(
        "POST",
        "/api/space/invitations",
        label === "" ? {} : { label },
      );
      const invitation =
        answer && typeof answer === "object"
          ? parseDirectoryInvitation((answer as { invitation?: unknown }).invitation)
          : null;
      // The link is shown only for a link that still admits someone: a
      // missing/unknown state is never defaulted to pending here.
      if (invitation === null || invitation.status !== "pending") {
        throw new ApiError(502, "invalid_answer", "invalid invitation");
      }
      const url = (answer as { url?: unknown }).url;
      void refreshInvitations();
      if (write !== invitationWriteRequest) return null;
      if (!account()?.is_admin) {
        patch({ managing: false });
        return null;
      }
      setState((draft) => {
        draft.invitations = [
          invitation,
          ...draft.invitations.filter((known) => known.id !== invitation.id),
        ];
        draft.managing = false;
      });
      return { invitation, url: typeof url === "string" && url !== "" ? url : null };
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
    if (untrack(() => state.hosted) === true) return revokeDirectoryInvitation(invitation);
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

  async function revokeDirectoryInvitation(invitation: string): Promise<boolean> {
    const write = ++invitationWriteRequest;
    patch({ managing: true, manageError: null });
    try {
      await directoryRequest<void>(
        "POST",
        `/api/space/invitations/${encodeURIComponent(invitation)}/revoke`,
      );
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
      // A Hosted Space's list also carries the directory's Authenticator and
      // Operator facts, so its refresh reads the directory again instead of
      // publishing the Record's narrower answer.
      if (untrack(() => state.hosted) === true) await refreshUsers();
      else adoptUsers(answer.users);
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
      if (untrack(() => state.hosted) === true) await refreshUsers();
      else adoptUsers(answer.users);
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: peopleRefusal(reason, "role"), managing: false });
      return false;
    }
  }

  // Removing a Member belongs to a Hosted Space's Control Plane directory: the
  // preview names what leaves with them, and the remove ends their Membership.
  async function memberRemoveImpact(user: string): Promise<DepartureImpact | null> {
    if (untrack(() => state.hosted) !== true) return null;
    try {
      return parseDepartureImpact(
        await directoryRequest<unknown>(
          "GET",
          `/api/space/members/${encodeURIComponent(user)}/remove-impact`,
        ),
      );
    } catch {
      return null;
    }
  }

  // The directory has already ended the Member's access; take the row out of
  // both cached lists before the roster read, so a failed read cannot leave a
  // removed Member looking actionable while its Retry is shown.
  function dropMember(user: string) {
    patch({
      users: untrack(() => state.users).filter((known) => known.id !== user),
      directoryMembers: untrack(() => state.directoryMembers).filter(
        (known) => known.local_user_id !== user,
      ),
    });
  }

  async function removeMember(user: string): Promise<boolean> {
    if (untrack(() => state.hosted) !== true) return false;
    patch({ managing: true, manageError: null, managePending: false });
    try {
      await directoryRequest<void>("POST", `/api/space/members/${encodeURIComponent(user)}/remove`);
      dropMember(user);
      await refreshUsers();
      patch({ managing: false });
      return true;
    } catch (reason) {
      // The directory answers 503 cleanup_pending after it has already removed
      // the Member: the roster is refreshed and the row stays gone, with the
      // background-cleanup notice rather than a failure.
      if (
        reason instanceof ApiError &&
        reason.status === 503 &&
        reason.code === "cleanup_pending"
      ) {
        dropMember(user);
        await refreshUsers();
        patch({ managing: false, managePending: true });
        return true;
      }
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  // A Local Space resets another User's Authenticator with a Record command; a
  // Hosted Space delegates to its Control Plane directory, where the Account's
  // Authenticator actually lives.
  async function resetAuthenticator(user: string): Promise<boolean> {
    if (untrack(() => state.hosted) !== true) return session.resetAuthenticator(user);
    patch({ managing: true, manageError: null });
    try {
      await directoryRequest<void>(
        "POST",
        `/api/space/members/${encodeURIComponent(user)}/reset-authenticator`,
      );
      await refreshUsers();
      patch({ managing: false });
      return true;
    } catch (reason) {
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
      hosted: state.hosted,
    }),
    ({ shown }) => {
      if (shown === "account") void session.refreshSessions();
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
      if (shown) void preferences.refreshSendingPreference();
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
    () => deps.open() && deps.section() === "models",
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
    memberRemoveImpact,
    removeMember,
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
    refreshSendingPreference: preferences.refreshSendingPreference,
    setInFlightMode: preferences.setInFlightMode,
    startAuthenticator: session.startAuthenticator,
    confirmAuthenticator: session.confirmAuthenticator,
    removeAuthenticator: session.removeAuthenticator,
    resetAuthenticator,
    revokeSession: session.revokeSession,
    refreshSessions: session.refreshSessions,
    removeVaultEntry: vault.removeVaultEntry,
    updateVaultEntry: vault.updateVaultEntry,
    replaceVaultValue: vault.replaceVaultValue,
    changePassword: session.changePassword,
  };
}
