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
  CatalogModelMatch,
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
  InFlightMode,
  LocalExecutionPolicy,
  MemberQuotaMode,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
  Rule,
  ScreenGeometry,
  SpaceMember,
  SshProbeResult,
  SshUpgradeJob,
  UsagePeriod,
  User,
} from "@/shared/api";
import { type Commands, isLocalDeployment, ProtocolError } from "@/shared/api";
import { ApiError, api, resolveDeployment } from "@/shared/http";
import {
  invalidArgumentReason,
  isInvalidArgument,
  providerWriteError,
  type WriteOutcome,
} from "@/shared/lib/errors";
import { uuidv7 } from "@/shared/lib/primitives";
import type { UsageKind } from "@/shared/lib/usage";
import {
  type CustomProviderInput,
  customProviderArguments,
  type ProviderConnectInput,
  type ProviderPreviewInput,
  vendorConnectArguments,
} from "@/widgets/provider-connect";
import { canonicalSettingsSection, effectiveSettingsSection, type SettingsSection } from "./route";
import { createPreferencesSection } from "./sections/preferences";
import { createSessionSection } from "./sections/session";
import type {
  SettingsState,
  SharedSettingsReads,
  SpaceLimitsPatch,
  SpaceLimitsSaveResult,
} from "./store";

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
  /** The current Computer list, used to patch against the latest record after slow RPCs. */
  computers?: Accessor<Computer[]>;
  setComputers: (computers: Computer[]) => void;
  onComputerRevoked?: (computer: string) => void;
  // Puts one Computer the Space answered in the shared list at once, before
  // the list reread lands.
  onComputerUpdated?: (computer: Computer) => void;
  // The shell's shared reader owns the Chat write and returns null when a newer
  // read replaced this one. Tests and standalone callers may omit it.
  readComputers?: () => Promise<Computer[] | null>;
  // The shell's shared Space-wide readers so record events and Settings share
  // one monotonic counter per read family. Standalone callers may omit them.
  sharedReads?: SharedSettingsReads;
  setProvidersModels: (providers: Provider[], models: Model[]) => void;
  refreshVault: () => Promise<"ready" | "error" | "superseded">;
  computerEvents: Accessor<number>;
  ruleEvents: Accessor<number>;
  loadMutes: () => Promise<void>;
  // The shell's guarded preference reader/writer: its answers are applied
  // only if no newer change landed while the command ran.
  readInFlightMode: () => Promise<void>;
  writeInFlightMode: (mode: InFlightMode) => Promise<void>;
  readApprovalMode: () => Promise<void>;
  writeApprovalMode: (mode: ApprovalMode) => Promise<void>;
  writeReviewModel: (model: string | null) => Promise<void>;
  onSpaceRenamed?: (name: string) => void;
  open: Accessor<boolean>;
  section: Accessor<SettingsSection | null>;
  // Whether the Space is a one-person Local Deployment. The shell owns this
  // derivation so the model, the dialog, and the route agree on it.
  soloLocal: Accessor<boolean>;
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

  // A late failure still releases the busy state, but is not an error on the
  // page the reader has moved to. Reads keep their own independent statuses.
  const soloLocal = () => deps.soloLocal();
  // The section the open dialog effectively shows. The route and the dialog
  // read the same authority, so a folded section never asks for its hidden
  // reads while the pane shows Preferences.
  const effectiveSection = () =>
    effectiveSettingsSection(deps.section(), soloLocal()) ?? "preferences";
  const canonicalSection = () => canonicalSettingsSection(effectiveSection());
  const pane = () => (deps.open() ? effectiveSection() : null);
  function capturePane() {
    const origin = untrack(pane);
    return () => untrack(pane) === origin;
  }
  function beginWrite() {
    const current = capturePane();
    patch({ managing: true, manageError: null });
    return (reason: unknown) => {
      patch({ managing: false, ...(current() ? { manageError: reason } : {}) });
    };
  }

  createEffect(pane, (next, previous) => {
    if (previous !== undefined && next !== previous) patch({ manageError: null });
  });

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
  let desktopCapabilityRequest = 0;
  let invitationsRequest = 0;
  let defaultThinkingRequest = 0;
  let invitationWriteRequest = 0;
  let rulesRequest = 0;
  // A batch of removals raises a rule event for every rule it removes. While
  // the batch runs, those events would read the half-removed list; the read
  // after the loop covers every removal.
  let batchRemovingRules = false;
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
    desktopCapabilityRequest += 1;
    invitationsRequest += 1;
    defaultThinkingRequest += 1;
    invitationWriteRequest += 1;
    rulesRequest += 1;
    myUsageRequest += 1;
    spaceUsageRequest += 1;
    spaceQuotaRequest += 1;
  });

  function invalidateInvitations(): void {
    invitationsRequest += 1;
    deps.sharedReads?.invalidateInvitations();
  }

  // The bill belongs to one account and one set of permissions. A same-period
  // retry may keep its figures, but a different account or role must never
  // inherit them; the shell resets this whole store on a Space switch, and
  // this guard covers an account or role change that lands in place.
  const usageIdentity = () => {
    const me = account();
    return me ? `${me.id}:${me.role}:${me.is_admin}` : "";
  };
  createEffect(usageIdentity, (owner, previous) => {
    if (previous && owner !== previous) {
      // Drop an answer still in flight from the previous account or role.
      myUsageRequest += 1;
      spaceUsageRequest += 1;
      spaceQuotaRequest += 1;
      patch({
        myUsage: null,
        myUsageStatus: "idle",
        spaceUsage: null,
        spaceUsageStatus: "idle",
        spaceQuota: null,
        spaceQuotaStatus: "idle",
      });
    }
  });

  async function refreshComputers(): Promise<void> {
    const request = ++computersRequest;
    const read = deps.readComputers;
    const events = untrack(deps.computerEvents);
    patch({ computersStatus: "loading" });
    try {
      const computers = read ? await read() : await commands.command("computer_list");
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
        commands.command("catalog_list"),
        commands.command("catalog_status"),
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
    if (deps.sharedReads) return await deps.sharedReads.refreshSpacePolicies();
    const request = ++policiesRequest;
    patch({ policiesStatus: "loading" });
    try {
      const space = await commands.command("space_settings");
      const deployment = await resolveDeployment(space);
      if (request !== policiesRequest) return false;
      patch({
        deployment,
        automationsPaused: space.automations_paused,
        allowPersonalProviders: space.allow_personal_providers ?? true,
        spaceLimits: space.limits ?? null,
        spaceSettingsLoaded: true,
        policiesStatus: "ready",
      });
      // The level belongs to the default Model, so it is read against the
      // Model list rather than from this policy answer alone.
      void refreshDefaultThinking();
      return true;
    } catch {
      if (request !== policiesRequest) return false;
      // Members and Models own this status. A refused policy read keeps the
      // last values and never turns another section's successful read into a
      // global error.
      patch({ policiesStatus: "error" });
      return false;
    }
  }

  // The Space policies' Retry, offered by the Members identity card and the
  // Models policy row. Only an unknown deployment that resolves Local needs
  // the invitation follow-up; Members keeps its own Users read and Retry.
  async function refreshPolicies(): Promise<boolean> {
    const unknown = untrack(() => state.deployment === null);
    const ready = await refreshSpacePolicies();
    if (ready && unknown) await refreshInvitations();
    return ready;
  }

  // Invitations belong to this Space in every Deployment. A Member has no
  // invitation list, so the section stays idle for that reader.
  async function refreshInvitations(): Promise<void> {
    if (deps.sharedReads) {
      await deps.sharedReads.refreshInvitations();
      return;
    }
    const request = ++invitationsRequest;
    // A personal Local Space has no invitation page; a caller that reaches this
    // read anyway must not ask the hidden endpoint.
    if (untrack(soloLocal)) {
      patch({ invitations: [], invitationsStatus: "idle" });
      return;
    }
    if (!untrack(() => account()?.is_admin)) {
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

  // The Approvals section lists every rule of the caller's Bots once. A
  // removal asks the Space to delete each rule in order and reads the list
  // once at the end, so the remaining rows are the authority even when one
  // of several removals found its rule already gone.
  async function refreshRules(): Promise<void> {
    const request = ++rulesRequest;
    patch({ rulesStatus: "loading" });
    try {
      const rules = await commands.command("rule_list", {});
      if (request !== rulesRequest) return;
      patch({ rules, rulesStatus: "ready" });
    } catch {
      if (request === rulesRequest) patch({ rulesStatus: "error" });
    }
  }

  async function removeRules(ruleIds: string[]): Promise<boolean> {
    if (ruleIds.length === 0) return true;
    const fail = beginWrite();
    let failed = false;
    let failure: unknown = null;
    batchRemovingRules = true;
    try {
      for (const rule of ruleIds) {
        try {
          await commands.command("rule_remove", { rule });
        } catch (reason) {
          failed = true;
          failure = reason;
        }
      }
    } finally {
      batchRemovingRules = false;
    }
    // The list is the authority whether every removal succeeded or one found
    // its rule already gone, so a partial answer still shows the truth.
    await refreshRules();
    if (failed) {
      fail(failure);
      return false;
    }
    patch({ managing: false });
    return true;
  }

  // The deterministic rule form in Approvals writes one rule for a Bot's
  // Home Computer and then rereads the caller's rules, so the new row appears
  // with the same presentation the other saved rules use.
  async function addRule(rule: {
    bot: string;
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
    computer?: string | null;
  }): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("rule_add", rule);
      await refreshRules();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function loadSettings() {
    const request = ++settingsRequest;
    patch({ managing: true, manageError: null });
    // The Space policies and the Vault do not belong to the catalog/roster
    // initialization barrier. Start them with the other reads so a slow
    // unrelated list cannot delay their data or Retry state; managing still
    // covers the whole opening.
    const policies = refreshSpacePolicies();
    const users = refreshUsers();
    void refreshVault();
    // Users do not wait for the policies. The invitation read follows the role
    // the member list supplied.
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
      role: member.role === "owner" || member.role === "admin" ? member.role : ("member" as const),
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
        invalidateInvitations();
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
      const isAdmin = self.role === "owner" || self.role === "admin";
      setAccount({
        ...me,
        role: self.role,
        is_admin: isAdmin,
      });
      if (!isAdmin && me.is_admin) {
        invalidateInvitations();
        patch({
          adminComputers: [],
          invitations: [],
          invitationsStatus: "idle",
        });
      }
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
    if (deps.sharedReads) {
      await deps.sharedReads.refreshUsers();
      return;
    }
    const request = ++peopleRequest;
    patch({ usersStatus: "loading" });
    await readUsers(request);
  }

  async function refreshPeople(readPolicies = true): Promise<void> {
    if (deps.sharedReads) {
      await deps.sharedReads.refreshPeople(readPolicies);
      return;
    }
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

  const preferences = createPreferencesSection({
    commands,
    patch,
    capturePane,
    beginWrite,
    state,
    // Read through deps at call time, as the closures here always did, so a
    // caller that replaces either function after this model was built is heard.
    readInFlightMode: () => deps.readInFlightMode(),
    writeInFlightMode: (mode) => deps.writeInFlightMode(mode),
    readApprovalMode: () => deps.readApprovalMode(),
    writeApprovalMode: (mode) => deps.writeApprovalMode(mode),
    writeReviewModel: (model) => deps.writeReviewModel(model),
  });
  const session = createSessionSection({
    commands,
    patch,
    accountOpen: () => untrack(pane) === "account",
    beginWrite,
    state,
    setState,
    account,
    refreshPeople,
  });

  async function refreshProviders(): Promise<void> {
    if (deps.sharedReads) {
      await deps.sharedReads.refreshProviders();
      return;
    }
    const request = ++providersRequest;
    patch({ providersStatus: "loading" });
    try {
      const [providers, models] = await Promise.all([
        commands.command("provider_list"),
        commands.command("model_list"),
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
  async function refreshDefaultThinking(): Promise<void> {
    if (deps.sharedReads) {
      await deps.sharedReads.refreshDefaultThinking();
      return;
    }
    const request = ++defaultThinkingRequest;
    try {
      const space = await commands.command("space_settings");
      if (request !== defaultThinkingRequest) return;
      patch({ defaultThinking: space.default_thinking ?? null });
    } catch {
      if (request !== defaultThinkingRequest) return;
      // A level that cannot be read is left out rather than shown stale: the
      // summary still names the Model.
      patch({ defaultThinking: null });
    }
  }

  async function connectVendor(input: ProviderConnectInput): Promise<boolean> {
    const fail = beginWrite();
    try {
      const added = await commands.command("provider_connect", vendorConnectArguments(input));
      await refreshProviders();
      patch({
        managing: false,
        lastProviderId: added?.provider ?? null,
        lastProviderDefault: added?.default_model ?? null,
      });
      return true;
    } catch (reason) {
      fail(providerWriteError(reason));
      return false;
    }
  }

  async function connectProvider(input: CustomProviderInput): Promise<boolean> {
    const fail = beginWrite();
    try {
      const added = await commands.command("provider_add", customProviderArguments(input));
      await refreshProviders();
      patch({
        managing: false,
        lastProviderId: added?.provider ?? null,
        lastProviderDefault: added?.default_model ?? null,
      });
      return true;
    } catch (reason) {
      fail(providerWriteError(reason));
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
      metadata_vendor?: string;
      api_key?: string;
    },
  ): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("provider_edit", { provider, ...changes });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(providerWriteError(reason));
      return false;
    }
  }

  // Tests one saved Provider's endpoint. The probe is a read: an unreachable
  // or unauthorized answer is its result, not a thrown command error.
  async function testProvider(provider: string, model?: string): Promise<ProviderTestResult> {
    return await commands.command(
      "provider_test",
      { provider, ...(model ? { model } : {}) },
      60_000,
    );
  }

  // Tests the form's unsaved draft before it spends a key on a connection.
  async function testProviderDraft(input: {
    provider?: string;
    baseUrl?: string;
    apiKey?: string;
    protocol?: ProviderProtocol;
    model?: string;
  }): Promise<ProviderTestResult> {
    return await commands.command(
      "provider_test",
      {
        ...(input.provider ? { provider: input.provider } : {}),
        ...(input.baseUrl ? { base_url: input.baseUrl } : {}),
        ...(input.protocol ? { protocol: input.protocol } : {}),
        ...(input.apiKey ? { api_key: input.apiKey } : {}),
        ...(input.model ? { model: input.model } : {}),
      },
      60_000,
    );
  }

  async function removeProvider(provider: string): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("provider_remove", { provider });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function refreshProviderModels(provider: string): Promise<"endpoint" | "metadata" | false> {
    const fail = beginWrite();
    try {
      const answer = await commands.command("provider_refresh", {
        provider,
      });
      await refreshProviders();
      patch({ managing: false });
      return answer?.refreshed_from === "endpoint" ? "endpoint" : "metadata";
    } catch (reason) {
      fail(providerWriteError(reason));
      return false;
    }
  }

  async function makeDefaultModel(model: string): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("model_default", { model });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function setModelOverrides(model: string, overrides: ModelOverrides): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("model_set", { model, overrides });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function resetModelFields(model: string, fields: ModelOverrideField[]): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("model_reset", { model, fields });
      await refreshProviders();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function searchCatalog(
    query: string,
    protocol: ProviderProtocol,
  ): Promise<CatalogModelMatch[]> {
    return await commands.command("catalog_search", {
      query,
      protocol,
      limit: 20,
    });
  }

  async function previewProvider(input: ProviderPreviewInput): Promise<ProviderPreviewResult> {
    return await commands.command("provider_preview", {
      ...(input.vendor ? { vendor: input.vendor } : {}),
      base_url: input.baseUrl ?? "",
      api_key: input.apiKey,
      ...(input.protocol ? { protocol: input.protocol } : {}),
      discover: true,
      ...(input.metadataVendor ? { metadata_vendor: input.metadataVendor } : {}),
    });
  }

  async function refreshCatalog(): Promise<boolean> {
    const current = ++catalogRefreshRequest;
    const fail = beginWrite();
    try {
      await commands.command("catalog_refresh");
      if (current !== catalogRefreshRequest) return false;
      const read = await refreshCatalogRead();
      if (current !== catalogRefreshRequest) return false;
      patch({ managing: false });
      return read;
    } catch (reason) {
      if (current !== catalogRefreshRequest) return false;
      fail(reason);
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

  let invitationRequest: {
    label: string;
    maxUses: number | null;
    recipient: string | null;
    id: string;
  } | null = null;

  async function createInvitation(
    label: string,
    maxUses?: number,
    recipient?: string,
  ): Promise<CreatedSpaceInvitation | null> {
    const write = ++invitationWriteRequest;
    const fail = beginWrite();
    // A direct invitation names one recipient and the wire contract keeps it
    // exclusive from a use limit, so it never carries max_uses.
    const directRecipient = recipient?.trim() ?? "";
    const direct = directRecipient !== "";
    const uses = direct ? null : (maxUses ?? 1);
    try {
      if (
        invitationRequest?.label !== label ||
        invitationRequest.maxUses !== uses ||
        invitationRequest.recipient !== (direct ? directRecipient : null)
      ) {
        invitationRequest = {
          label,
          maxUses: uses,
          recipient: direct ? directRecipient : null,
          id: typeof crypto.randomUUID === "function" ? crypto.randomUUID() : uuidv7(),
        };
      }
      const requestId = invitationRequest.id;
      const answer = direct
        ? await api.createSpaceInvitation(label, requestId, undefined, directRecipient)
        : await api.createSpaceInvitation(label, requestId, uses ?? 1);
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
      fail(peopleRefusal(reason, "invitation"));
      return null;
    }
  }

  async function revokeInvitation(invitation: string): Promise<boolean> {
    const write = ++invitationWriteRequest;
    const fail = beginWrite();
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
      fail(peopleRefusal(reason, "invitation"));
      return false;
    }
  }

  async function setUserRole(user: string, role: "admin" | "member"): Promise<boolean> {
    const fail = beginWrite();
    try {
      const answer = await commands.command("user_set_role", {
        user,
        role,
      });
      adoptUserAnswer(answer.users);
      await refreshUsers();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(peopleRefusal(reason, "role"));
      return false;
    }
  }

  async function transferSpace(user: string): Promise<boolean> {
    const fail = beginWrite();
    try {
      const answer = await commands.command("user_transfer", {
        user,
      });
      adoptUserAnswer(answer.users);
      await refreshUsers();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(peopleRefusal(reason, "role"));
      return false;
    }
  }

  async function renameSpace(name: string): Promise<boolean> {
    const trimmed = name.trim();
    if (trimmed === "") return false;
    const fail = beginWrite();
    try {
      const answer = await api.renameSpace(trimmed);
      setState((draft) => {
        if (draft.deployment) draft.deployment.space_name = answer.name;
        draft.managing = false;
      });
      deps.onSpaceRenamed?.(answer.name);
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function memberRemoveImpact(localUserId: string): Promise<DepartureImpact | null> {
    // The preview is a read with its own inline failure. Keep the pane busy,
    // but do not clear or replace another operation's management error.
    patch({ managing: true });
    try {
      return await api.memberRemoveImpact(localUserId);
    } catch {
      return null;
    } finally {
      patch({ managing: false });
    }
  }

  async function removeMember(localUserId: string): Promise<"removed" | "cleanup_pending" | false> {
    const fail = beginWrite();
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
      fail(reason);
      return false;
    }
  }

  async function leaveImpact(): Promise<DepartureImpact | null> {
    patch({ managing: true });
    try {
      return await api.leaveImpact();
    } catch {
      return null;
    } finally {
      patch({ managing: false });
    }
  }

  async function leaveSpace(): Promise<"left" | "cleanup_pending" | false> {
    const fail = beginWrite();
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
      fail(reason);
      return false;
    }
  }

  async function refreshQuotaStatus(): Promise<void> {
    try {
      const status = await commands.command("quota_status");
      patch({ quotaStatus: status });
    } catch {
      // Optional lightweight read; older Spaces or offline sockets skip silently.
    }
  }

  async function refreshMyUsage(period?: UsagePeriod, kind?: UsageKind): Promise<void> {
    const request = ++myUsageRequest;
    const [currentPeriod, currentKind] = untrack(
      () => [state.usagePeriod, state.myUsageKind] as const,
    );
    const activePeriod = period ?? currentPeriod;
    const activeKind = kind ?? currentKind;
    // The selection and its results are one snapshot. A failed request must
    // never leave the previous bill under a different period or family.
    patch({
      usagePeriod: activePeriod,
      myUsageKind: activeKind,
      ...(activePeriod !== currentPeriod || activeKind !== currentKind ? { myUsage: null } : {}),
      myUsageStatus: "loading",
    });
    try {
      const summary = await commands.command("usage_summary", {
        scope: "me",
        period: activePeriod,
        // An `all` read stays off the wire: an older Space rejects the unknown
        // field, and `all` is that Space's own default.
        ...(activeKind === "all" ? {} : { kind: activeKind }),
      });
      if (request !== myUsageRequest) return;
      patch({ myUsage: summary, myUsageStatus: "ready" });
    } catch {
      if (request === myUsageRequest) patch({ myUsageStatus: "error" });
    }
  }

  async function refreshSpaceUsage(period?: UsagePeriod): Promise<void> {
    const request = ++spaceUsageRequest;
    if (!untrack(() => account()?.is_admin)) {
      patch({ spaceUsage: null, spaceUsageStatus: "idle" });
      return;
    }
    const currentPeriod = untrack(() => state.spaceUsagePeriod);
    const activePeriod = period ?? currentPeriod;
    // A same-period refresh keeps the last successful answer while it runs and
    // if it fails; the section marks the retry without relabelling another
    // period's figures. A new period clears first. The session and Space reset
    // clears this store entirely, so no previous account's bill survives a
    // switch.
    patch({
      spaceUsagePeriod: activePeriod,
      ...(activePeriod === currentPeriod ? {} : { spaceUsage: null }),
      spaceUsageStatus: "loading",
    });
    try {
      const summary = await commands.command("usage_summary", {
        scope: "space",
        period: activePeriod,
        // A Space read always covers every family; an older Space rejects the
        // unknown `kind` field, and `all` is that Space's own default.
      });
      if (request !== spaceUsageRequest) return;
      patch({ spaceUsage: summary, spaceUsageStatus: "ready" });
    } catch {
      if (request === spaceUsageRequest) patch({ spaceUsageStatus: "error" });
    }
  }

  async function refreshSpaceQuota(): Promise<void> {
    const request = ++spaceQuotaRequest;
    if (!untrack(() => account()?.is_admin)) {
      patch({ spaceQuota: null, spaceQuotaStatus: "idle" });
      return;
    }
    patch({ spaceQuotaStatus: "loading" });
    try {
      const quota = await commands.command("space_quota_get");
      if (request !== spaceQuotaRequest) return;
      patch({ spaceQuota: quota, spaceQuotaStatus: "ready" });
    } catch {
      if (request === spaceQuotaRequest) patch({ spaceQuotaStatus: "error" });
    }
  }

  async function setSpaceQuotaDefault(limitMicroUsd: number | null): Promise<boolean> {
    const fail = beginWrite();
    try {
      const quota = await commands.command("space_quota_default_set", {
        monthly_limit_micro_usd: limitMicroUsd ?? undefined,
      });
      patch({ spaceQuota: quota, spaceQuotaStatus: "ready", managing: false });
      void refreshSpaceUsage();
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function setSpaceQuotaMember(
    user: string,
    mode: MemberQuotaMode,
    limitMicroUsd: number | null,
  ): Promise<boolean> {
    const fail = beginWrite();
    try {
      const quota = await commands.command("space_quota_member_set", {
        user,
        mode,
        ...(mode === "custom" ? { monthly_limit_micro_usd: limitMicroUsd ?? 0 } : {}),
      });
      patch({ spaceQuota: quota, spaceQuotaStatus: "ready", managing: false });
      void refreshSpaceUsage();
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  // A create or delete changes the quota; a failed read keeps the last answer,
  // because the command itself already succeeded.
  async function refreshDesktopCapability(): Promise<void> {
    if (deps.sharedReads) {
      await deps.sharedReads.refreshDesktopCapability();
      return;
    }
    const request = ++desktopCapabilityRequest;
    try {
      const capabilities = await commands.command("computer_capabilities");
      if (request !== desktopCapabilityRequest) return;
      patch({ computersCapability: capabilities });
    } catch {
      // The list still shows; the next settings read tries again.
    }
  }

  // The Admin's read-only inventory belongs to the Computers page in both
  // scopes: the Personal list needs it to know whether the Space scope has
  // Hosted Computers to switch to, and the Space scope lists it. A personal
  // Computer write still refreshes both lists, but this read runs only while
  // that page is open. Only the newest request may fill the inventory.
  let adminComputersRequest = 0;
  onCleanup(() => {
    adminComputersRequest += 1;
  });
  const canReadAdminComputers = () =>
    deps.open() && canonicalSection() === "computers" && account()?.is_admin === true;

  async function refreshAdminComputers(): Promise<void> {
    const request = ++adminComputersRequest;
    if (!untrack(canReadAdminComputers)) {
      if (!untrack(() => account()?.is_admin))
        patch({ adminComputers: [], adminComputersStatus: "idle" });
      return;
    }
    patch({ adminComputersStatus: "loading" });
    try {
      const answer = await commands.command("computer_admin_inventory");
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

  // A Computer change owns one busy/error lifecycle: mark the pane busy, commit
  // one command, read the lists the change touched, and leave the pane. A list
  // read that fails still fails the change, so the User can retry it. A refusal
  // the field answers inline is not repeated in the pane's banner.
  async function writeComputerChangeOutcome(
    write: () => Promise<unknown>,
    refresh: () => Promise<void> = refreshComputerLists,
    inline?: (reason: unknown) => boolean,
  ): Promise<WriteOutcome> {
    const fail = beginWrite();
    try {
      await write();
      await refresh();
      patch({ managing: false });
      return { ok: true };
    } catch (reason) {
      if (inline?.(reason)) patch({ managing: false });
      else fail(reason);
      return { ok: false, error: reason };
    }
  }

  async function writeComputerChange(
    write: () => Promise<unknown>,
    refresh: () => Promise<void> = refreshComputerLists,
  ): Promise<boolean> {
    return (await writeComputerChangeOutcome(write, refresh)).ok;
  }

  async function resetComputer(computer: string): Promise<boolean> {
    return await writeComputerChange(() => commands.command("computer_reset", { computer }));
  }

  // A Local Computer's execution policy covers every Bot that acts for its
  // owner there. The owner is the only writer; the Space refuses anyone else.
  async function setComputerExecutionPolicy(
    computer: Computer,
    policy: LocalExecutionPolicy,
  ): Promise<boolean> {
    return await writeComputerChange(() =>
      commands.command("computer_execution_policy_set", { computer: computer.id, policy }),
    );
  }

  // App grants and the foreground preference are machine-level owner policy.
  // The command answers the authoritative Computer view; put it in the shared
  // list immediately, then run the ordinary Computer refresh and error flow.
  async function setComputerAppForegroundPolicy(
    computer: Computer,
    requireForegroundConsent: boolean,
  ): Promise<boolean> {
    return await writeComputerChange(async () => {
      const updated = await commands.command("computer_app_foreground_policy_set", {
        computer: computer.id,
        require_foreground_consent: requireForegroundConsent,
      });
      deps.onComputerUpdated?.(updated);
    });
  }

  async function revokeComputerAppGrant(computer: Computer, appId: string): Promise<boolean> {
    return await writeComputerChange(async () => {
      const updated = await commands.command("computer_app_grant_revoke", {
        computer: computer.id,
        app_id: appId,
      });
      deps.onComputerUpdated?.(updated);
    });
  }

  // A Local Computer's update policy is its owner's alone: whether the Space
  // asks before updating it or updates it when idle. The Space refuses anyone
  // else, and a record written before the choice existed reads as ask.
  async function setComputerUpdatePolicy(
    computer: Computer,
    policy: ComputerUpdatePolicy,
  ): Promise<boolean> {
    return await writeComputerChange(() =>
      commands.command("computer_set_update_policy", { computer: computer.id, policy }),
    );
  }

  // Starts one of the caller's Local Computers updating to the Space's version.
  // The command answers once the update is on its way, not when it finishes;
  // the returned view says the Computer is updating and the page follows it. A
  // refusal is the dialog's banner, so the page keeps its controls.
  async function applyComputerUpdate(computer: string): Promise<Computer | null> {
    const fail = beginWrite();
    try {
      const updated = await commands.command("computer_apply_update", { computer });
      deps.onComputerUpdated?.(updated);
      patch({ managing: false });
      return updated;
    } catch (reason) {
      fail(reason);
      return null;
    }
  }

  // Reads one Computer for a page following its update, so each stage reaches
  // the shared list without waiting for the next record event.
  async function readComputer(computer: string): Promise<Computer | null> {
    const computers = await commands.command("computer_list");
    const found = computers.find((known) => known.id === computer) ?? null;
    if (found !== null) deps.onComputerUpdated?.(found);
    return found;
  }

  // Requests the native permission guide or settings pane on the owner's
  // online Local Computer. The Computer's readable answer travels back to the
  // permission section; a refusal throws so the section can show its reason.
  async function requestComputerPermission(
    computer: Computer,
    permission: string,
    openSettings: boolean,
  ): Promise<string> {
    const answer = await commands.command("computer_permission_request", {
      computer: computer.id,
      permission,
      open_settings: openSettings,
    });
    return typeof answer.message === "string" ? answer.message : "";
  }

  // A Local Computer's working directory is the root every Bot's own folder
  // sits in. New files follow the new path; files already written stay where
  // they are. The refusal travels back so the row can name what the Space said.
  async function setComputerWorkspace(
    computer: Computer,
    workspace: string,
  ): Promise<WriteOutcome> {
    const next = workspace.trim();
    return await writeComputerChangeOutcome(
      async () => {
        const updated = await commands.command("computer_update", {
          computer: computer.id,
          working_dir: next,
        });
        // The command answers the Computer as the Space now holds it, with the
        // canonical path its daemon confirmed. Put it in the shared list at
        // once so the row and the success note name that path.
        deps.onComputerUpdated?.(updated);
      },
      refreshComputerLists,
      isInvalidArgument,
    );
  }

  // A Local Computer's background-process limit applies live on its daemon;
  // the Space records no event and returns the refreshed Computer view.
  async function setComputerBackgroundLimit(
    computer: Computer,
    limit: number,
  ): Promise<WriteOutcome> {
    return await writeComputerChangeOutcome(
      async () => {
        const updated = await commands.command("computer_update", {
          computer: computer.id,
          max_background_processes: limit,
        });
        deps.onComputerUpdated?.(updated);
      },
      refreshComputerLists,
      isInvalidArgument,
    );
  }

  // A Computer's local MCP servers are read and replaced whole on the owner's
  // machine. A read returns the complete table so the editor can preserve the
  // fields it does not show; a successful save puts the refreshed inventory
  // into the shared list at once so the detail page and Bot panel follow.
  async function getComputerMcpConfig(computer: Computer): Promise<ComputerMcpConfigResult> {
    return await commands.command("computer_mcp_config_get", { computer: computer.id });
  }

  async function setComputerMcpConfig(
    computer: Computer,
    servers: ComputerMcpServerConfig[],
  ): Promise<ComputerMcpConfigResult> {
    const answer = await commands.command("computer_mcp_config_set", {
      computer: computer.id,
      servers,
    });
    if (answer.error === undefined) {
      const known = new Map((computer.mcp_servers ?? []).map((server) => [server.name, server]));
      const mcp_servers = answer.servers.map(
        (server) => known.get(server.name) ?? { name: server.name, state: "idle" as const },
      );
      const updated: Computer = { ...computer, mcp_servers };
      delete updated.mcp_error;
      deps.onComputerUpdated?.(updated);
    }
    return answer;
  }

  // A cold-start local MCP server (`npx -y` / `uvx`) may wait up to the
  // Space's COMPUTER_MCP_STARTUP_BUDGET (310s), so the client timeout sits
  // just past that window instead of failing at the default 20s command bound.
  const COMPUTER_MCP_TEST_TIMEOUT_MS = 315_000;

  async function testComputerMcp(
    computer: Computer,
    server: string,
  ): Promise<ComputerMcpTestResult> {
    const answer = await commands.command(
      "computer_mcp_test",
      {
        computer: computer.id,
        server,
      },
      COMPUTER_MCP_TEST_TIMEOUT_MS,
      undefined,
      { idempotent: false },
    );
    const latest = deps.computers?.().find((entry) => entry.id === computer.id) ?? computer;
    if (latest.mcp_servers !== undefined) {
      const mcp_servers = latest.mcp_servers.map((entry) =>
        entry.name === server
          ? answer.connected
            ? { name: entry.name, state: "running" as const, tool_count: answer.tool_count }
            : { name: entry.name, state: "failed" as const }
          : entry,
      );
      deps.onComputerUpdated?.({ ...latest, mcp_servers });
    }
    return answer;
  }

  async function createComputer(input: {
    name: string;
    sharing: Computer["sharing"];
  }): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("computer_create", input);
      await refreshComputerLists();
      await refreshDesktopCapability();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  // An SSH host may spend the Space's whole dial and handshake budget before
  // the Space answers, which is longer than the command's default wait.
  const SSH_COMMAND_TIMEOUT_MS = 30_000;

  // A probe is a read: it sets no `managing` and leaves the form's step in
  // place. A refused command answers null so the dialog banners it, while the
  // probe's own `error` stays on the answer for the form to show inline.
  async function probeSshComputer(input: ComputerSshProbe): Promise<SshProbeResult | null> {
    const current = capturePane();
    patch({ manageError: null });
    try {
      return await commands.command("computer_ssh_probe", input, SSH_COMMAND_TIMEOUT_MS);
    } catch (reason) {
      if (current()) patch({ manageError: reason });
      return null;
    }
  }

  async function createSshComputer(input: ComputerSshCreate): Promise<boolean> {
    return await writeComputerChange(() =>
      commands.command("computer_ssh_create", input, SSH_COMMAND_TIMEOUT_MS),
    );
  }

  async function updateSshComputer(input: ComputerSshUpdate): Promise<boolean> {
    return await writeComputerChange(() =>
      commands.command("computer_ssh_update", input, SSH_COMMAND_TIMEOUT_MS),
    );
  }

  async function wakeComputer(computer: string): Promise<boolean> {
    return await writeComputerChange(() => commands.command("computer_wake", { computer }));
  }

  async function renameComputer(computer: string, name: string): Promise<boolean> {
    return await writeComputerChange(() => commands.command("computer_rename", { computer, name }));
  }

  async function setDesktopQuotas(perUser: number, perSpace: number): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("space_quotas_update", {
        hosted_computers_per_user: perUser,
        hosted_computers_per_space: perSpace,
      });
      await refreshDesktopCapability();
      patch({ managing: false });
      return true;
    } catch (reason) {
      // The shared banner flattens invalid_argument; this form needs the
      // Space's actionable platform-limit sentence instead.
      fail(invalidArgumentReason(reason) ?? reason);
      return false;
    }
  }

  async function setSpaceLimits(input: SpaceLimitsPatch): Promise<SpaceLimitsSaveResult> {
    const fail = beginWrite();
    try {
      const result = await commands.command("space_limits_update", input);
      patch({ spaceLimits: result.limits, managing: false });
      return { ok: true, activeAboveLimit: result.active_above_limit };
    } catch (reason) {
      // Keep the editor open with its draft; the dialog banner shows the
      // Space's actionable platform-limit sentence.
      fail(invalidArgumentReason(reason) ?? reason);
      return { ok: false, activeAboveLimit: false };
    }
  }

  async function stopComputer(computer: string): Promise<boolean> {
    return await writeComputerChange(() => commands.command("computer_stop", { computer }));
  }

  async function stopAdminComputer(computer: string): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("computer_admin_stop", { computer });
      await Promise.all([refreshAdminComputers(), refreshDesktopCapability()]);
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  async function deleteComputer(computer: string): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("computer_delete", { computer });
      await refreshComputerLists();
      await refreshDesktopCapability();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  // The default makes a Computer shared; naming "exclusive" takes the shared
  // access back, which `computer_update` allows natively.
  async function shareComputer(
    computer: string,
    sharing: Computer["sharing"] = "shared",
  ): Promise<boolean> {
    return await writeComputerChange(() =>
      commands.command("computer_update", {
        computer,
        sharing,
      }),
    );
  }

  // A Hosted Computer's screen size covers every Bot desktop on it. The write
  // also names the sharing, because `computer_update` is one command for the
  // Computer's settings, and the current sharing stays as it is.
  async function setComputerScreenGeometry(
    computer: Computer,
    geometry: ScreenGeometry,
  ): Promise<boolean> {
    return await writeComputerChange(() =>
      commands.command("computer_update", {
        computer: computer.id,
        sharing: computer.sharing,
        screen_geometry: geometry,
      }),
    );
  }

  // The new record's id travels back to the section so it can open the
  // Computer's details after the pair succeeds. A refused pair answers null.
  async function addComputer(code: string): Promise<string | null> {
    const fail = beginWrite();
    try {
      // Pairing adds the Computer and lets the Space's default Primary Bot
      // grant apply (under Ask once), matching CLI and Primary Bot pairing.
      const added = await commands.command("computer_add", { code });
      await refreshComputerLists();
      patch({ managing: false });
      return typeof added.id === "string" && added.id !== "" ? added.id : null;
    } catch (reason) {
      // The code field (or native setup card) already explains a rejected
      // code. Preserve the dialog's error for connectivity and other failures.
      if (isInvalidArgument(reason)) patch({ managing: false });
      else fail(reason);
      return null;
    }
  }

  // Mints a one-time pairing token for adding another Computer. It is a read
  // of a fresh secret rather than a Computer write, so it neither owns the
  // dialog's busy flag nor touches the list; a refusal answers null so the Add
  // view can show the failure beside the button, while the dialog banners the
  // Space's reason.
  async function createComputerPairToken(): Promise<ComputerPairToken | null> {
    const current = capturePane();
    patch({ manageError: null });
    try {
      return await api.createComputerPairToken();
    } catch (reason) {
      if (current()) patch({ manageError: reason });
      return null;
    }
  }

  // Starts an SSH Computer's upgrade to a Local Computer. The owner confirmed
  // it before this call; the Space runs the work in the background and answers
  // the job the section polls, so this request never waits for the upgrade.
  async function startSshUpgrade(computer: string, releaseBase?: string): Promise<string | null> {
    const fail = beginWrite();
    try {
      const base = releaseBase?.trim() ?? "";
      const started = await api.startSshUpgrade(computer, {
        confirm: true,
        ...(base === "" ? {} : { release_base: base }),
      });
      patch({ managing: false });
      return typeof started.job === "string" && started.job !== "" ? started.job : null;
    } catch (reason) {
      fail(reason);
      return null;
    }
  }

  // Reads one SSH upgrade job. A finished job rereads the Computers list
  // before answering, so the new Local Computer is ready to open; a read that
  // fails answers null and leaves the failure to the section's own step view.
  async function readSshUpgrade(computer: string, job: string): Promise<SshUpgradeJob | null> {
    try {
      const status = await api.sshUpgradeJob(computer, job);
      if (
        status.state === "succeeded" &&
        typeof status.computer === "string" &&
        status.computer !== ""
      ) {
        await refreshComputers();
      }
      return status;
    } catch {
      return null;
    }
  }

  async function revokeComputer(computer: string): Promise<boolean> {
    const fail = beginWrite();
    try {
      await commands.command("computer_revoke", { computer });
      // The withdrawal succeeded even if the following list read fails. Keep
      // the reference for existing grants without offering it as a target.
      deps.onComputerRevoked?.(computer);
      await refreshComputers();
      patch({ managing: false });
      return true;
    } catch (reason) {
      fail(reason);
      return false;
    }
  }

  // A Computer Grant lets one of the caller's Bots use one of their Local
  // Computers. The write answers the Computer's fresh roster, but the shared
  // Computers list belongs to the shell, so the open rows read it again rather
  // than keeping their own copy.
  async function writeComputerGrant(write: () => Promise<unknown>): Promise<boolean> {
    return await writeComputerChange(write, refreshComputers);
  }

  async function grantBot(computer: string, bot: string): Promise<boolean> {
    return await writeComputerGrant(() =>
      commands.command("computer_grant_add", { computer, bot }),
    );
  }

  async function revokeBotGrant(computer: string, bot: string): Promise<boolean> {
    return await writeComputerGrant(() =>
      commands.command("computer_grant_remove", { computer, bot }),
    );
  }

  // The Account section reads the clients signed in as this User when it opens:
  // the list is about sessions, not about the Space's configuration, and it
  // changes whenever another client signs in or out.
  createEffect(
    () =>
      deps.open() &&
      effectiveSection() === "account" &&
      // The section reads Sessions only where Account security renders inline,
      // which is a Local Deployment's SingleOrigin Space: a Hosted Deployment
      // keeps its Account in the Console.
      isLocalDeployment(state.deployment) &&
      state.deployment?.address_mode === "single_origin",
    (shown, previous) => {
      if (shown && previous !== true) void session.refreshSessions();
    },
  );

  // The Space mute is read with Preferences, where its group now lives, and on
  // any legacy address (Notifications, Space Labs) that resolves there, so the
  // rest of the client does not depend on the push endpoint being configured.
  createEffect(
    () => deps.open() && canonicalSection() === "preferences",
    (shown, previous) => {
      if (shown && previous !== true) {
        void deps.loadMutes();
        // Concurrency occupancy and limits move while the dialog is closed, so
        // opening Preferences reads the Space policies again.
        void refreshSpacePolicies();
      }
    },
  );

  // The sending preference belongs to the signed-in User, so Preferences (and
  // any legacy alias that lands on it) and Approvals read it when they open.
  createEffect(
    () =>
      deps.open() && (canonicalSection() === "preferences" || canonicalSection() === "approvals"),
    (shown, previous) => {
      if (shown && previous !== true) void preferences.refreshPreferences();
    },
  );

  // The saved rules also belong to the signed-in User and are read when the
  // Approvals section opens, after a removal asks them to read again.
  createEffect(
    () => deps.open() && effectiveSection() === "approvals",
    (shown, previous) => {
      if (shown && previous !== true) void refreshRules();
    },
  );

  // Invitations live inside Members for Admins, so opening Members refreshes
  // them.
  createEffect(
    () => deps.open() && effectiveSection() === "members" && account()?.is_admin === true,
    (shown, previous) => {
      if (shown && previous !== true) void refreshInvitations();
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

  // The Computers page reads the Admin inventory when it opens, whichever
  // scope it starts on: the Personal list offers the Space scope only for a
  // Space whose inventory is not empty, and a direct Space address shows it.
  createEffect(
    () => deps.open() && canonicalSection() === "computers" && account()?.is_admin === true,
    (shown, previous) => {
      if (shown && previous !== true) void refreshAdminComputers();
    },
  );

  // The unified Usage page opens on the reader's own bill; the Space bill has
  // no scope yet, so the Workbench asks for it when the reader switches into
  // the Space scope. A direct Space address reads both, so switching back to
  // the Personal scope already has its answer.
  createEffect(
    () => deps.open() && canonicalSection() === "usage" && usageIdentity(),
    (shown, previous) => {
      if (shown && previous !== shown) void refreshMyUsage();
    },
  );

  createEffect(
    () =>
      deps.open() &&
      effectiveSection() === "space-usage" &&
      account()?.is_admin === true &&
      usageIdentity(),
    (shown, previous) => {
      if (shown && previous !== shown) {
        void refreshSpaceUsage();
        void refreshSpaceQuota();
      }
    },
  );

  createEffect(
    () => deps.open() && canonicalSection() === "models",
    (shown, previous) => {
      if (shown && previous !== true) void refreshQuotaStatus();
    },
  );

  // Another client's Computer change reaches an open Admin inventory, and an
  // open Personal Computers list: a Computer created by another client or
  // redeemed with a one-time pairing token appears without a manual retry. The
  // unified Computers page hosts both scopes regardless of whether it opened
  // via `computers` or `space-computers`, so either refreshes both lists.
  createEffect(
    () => deps.computerEvents(),
    (count, previous) => {
      if (previous === undefined || count === previous) return;
      const section = untrack(() => (deps.open() ? canonicalSection() : null));
      if (section === "computers") {
        void refreshComputers();
        void refreshAdminComputers();
      }
    },
  );

  // A rule another client saved or removed reaches an open Approvals list, and
  // refreshes Preferences (including legacy aliases that land on Preferences).
  createEffect(
    () => deps.ruleEvents(),
    (count, previous) => {
      if (previous === undefined || count === previous) return;
      if (batchRemovingRules) return;
      const section = untrack(() => (deps.open() ? canonicalSection() : null));
      if (section === "approvals" || section === "preferences") {
        void preferences.refreshPreferences();
      }
      if (section === "approvals") void refreshRules();
    },
  );

  return {
    loadSettings,
    refreshComputers,
    refreshCatalogRead,
    refreshUsers,
    refreshPeople,
    refreshSpacePolicies,
    refreshPolicies,
    refreshInvitations,
    refreshVaultRead: refreshVault,
    refreshProviders,
    createComputer,
    probeSshComputer,
    createSshComputer,
    updateSshComputer,
    renameComputer,
    setDesktopQuotas,
    setSpaceLimits,
    refreshAdminComputers,
    stopAdminComputer,
    wakeComputer,
    stopComputer,
    deleteComputer,
    shareComputer,
    resetComputer,
    setComputerExecutionPolicy,
    setComputerAppForegroundPolicy,
    revokeComputerAppGrant,
    setComputerUpdatePolicy,
    applyComputerUpdate,
    readComputer,
    setComputerWorkspace,
    setComputerBackgroundLimit,
    getComputerMcpConfig,
    setComputerMcpConfig,
    testComputerMcp,
    requestComputerPermission,
    setComputerScreenGeometry,
    addComputer,
    createComputerPairToken,
    startSshUpgrade,
    readSshUpgrade,
    revokeComputer,
    grantBot,
    revokeBotGrant,
    connectVendor,
    connectProvider,
    editProvider,
    testProvider,
    testProviderDraft,
    removeProvider,
    refreshProviderModels,
    makeDefaultModel,
    setModelOverrides,
    resetModelFields,
    searchCatalog,
    previewProvider,
    refreshCatalog,
    createInvitation,
    revokeInvitation,
    setUserRole,
    transferSpace,
    renameSpace,
    setAutomationsPaused: preferences.setAutomationsPaused,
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
    setReviewModel: preferences.setReviewModel,
    addException: preferences.addException,
    removeException: preferences.removeException,
    toggleException: preferences.toggleException,
    refreshRules,
    removeRules,
    addRule,
    startAuthenticator: session.startAuthenticator,
    confirmAuthenticator: session.confirmAuthenticator,
    removeAuthenticator: session.removeAuthenticator,
    memberRemoveImpact,
    removeMember,
    leaveImpact,
    leaveSpace,
    revokeSession: session.revokeSession,
    revokeOtherSessions: session.revokeOtherSessions,
    refreshSessions: session.refreshSessions,
    changePassword: session.changePassword,
  };
}
