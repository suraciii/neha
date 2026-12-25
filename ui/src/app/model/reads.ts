// The app's shared reads and the identity/account posture they produce:
// Computers, the Hosted Space name, pending invitations, the signed-in Host's
// identity factors, and the Console links/operator posture. Signals live here
// so the shell and Settings observe the same answers; writes stay with the
// app that owns the stores.
import { createEffect, createSignal, onCleanup, untrack } from "solid-js";
import { type ConsoleLinks, fetchSpaceInvitationCount } from "@/app/shell/consoleLinks";
import type { ChatState } from "@/pages/chat";
import type { SettingsState, SharedSettingsReads } from "@/pages/settings";
import { lockedOutIfSignedOut as lockedOutRule } from "@/shared/account";
import type {
  Commands,
  Computer,
  DeploymentConfig,
  HostMe,
  SpaceSettings,
  User,
} from "@/shared/api";
import { api, consoleUrl, isLocalDeployment, isSoloLocal, resolveDeployment } from "@/shared/api";
import { spacePageBridge } from "@/shared/desktop";
import { clearPwaShellCache, syncPwaSpaceName } from "@/shared/lib/browser";
import { computerDisplayName } from "@/shared/lib/computers";
import { failureLooksLikeOfflineComputer, messageFor } from "@/shared/lib/errors";
import type { ShellState } from "./store";

export interface AppReadsInputs {
  commands: Commands;
  chatState: ChatState;
  settingsState: SettingsState;
  shellState: ShellState;
  updateChat: (patch: Partial<ChatState>) => void;
  updateSettings: (patch: Partial<SettingsState>) => void;
  updateShell: (patch: Partial<ShellState>) => void;
  hostFallback: () => boolean;
}

export function createAppReads(inputs: AppReadsInputs) {
  const {
    commands,
    chatState,
    settingsState,
    shellState,
    updateChat,
    updateSettings,
    updateShell,
    hostFallback,
  } = inputs;
  // Every Computer read shares one generation. The newest answer is the only
  // one applied to the Chat store; an older caller learns that it was replaced
  // so Settings can read again instead of publishing stale data or an error.
  let computersGeneration = 0;
  async function readComputers(): Promise<Computer[] | null> {
    const generation = ++computersGeneration;
    updateSettings({ computersStatus: "loading" });
    try {
      const computers = await commands.command("computer_list");
      if (generation !== computersGeneration) return null;
      const offlineError = shellState.error ? messageFor(shellState.error) : null;
      updateChat({ computers });
      // A refresh that shows the Computer now online makes an offline refusal
      // left on the page stale; drop only that error, never another failure.
      if (
        offlineError !== null &&
        failureLooksLikeOfflineComputer(offlineError) &&
        computers.some((known) => {
          if (known.kind !== "local" || !known.online) return false;
          const names = [known.name, computerDisplayName(known, computers)];
          return names.some(
            (name) => typeof name === "string" && name !== "" && offlineError.includes(name),
          );
        })
      ) {
        updateShell({ error: null });
      }
      updateSettings({ computersStatus: "ready" });
      return computers;
    } catch (reason) {
      if (generation !== computersGeneration) return null;
      updateSettings({ computersStatus: "error" });
      throw reason;
    }
  }

  // The Hosted Space reads its own identity once per signed-in Account. The
  // name is decoration: a refused read leaves the roster without a Space chip
  // and the title on the host, rather than holding the client on Boot.
  let hostedSpaceRead = 0;
  async function readHostedSpace(): Promise<void> {
    const read = ++hostedSpaceRead;
    // The desktop shell names its Space from its own saved list, so the
    // directory is not read there.
    if (spacePageBridge() !== null) {
      setHostedSpace(null);
      return;
    }
    // The Account effect that opens this read already tracks the Account; the
    // deployment is the boot's answer, not something this read waits on.
    const config = untrack(deployment);
    if (config?.address_mode !== "subdomain" || config.ux_mode !== "multi") {
      setHostedSpace(null);
      return;
    }
    try {
      const space = await commands.command("space_settings");
      if (read !== hostedSpaceRead) return;
      acceptSpaceSettings(space);
      setHostedSpace({
        name: space.space_name ?? null,
        yourSpacesUrl: consoleUrl(config, "spaces") ?? "",
      });
    } catch {
      if (read !== hostedSpaceRead) return;
      setHostedSpace(null);
    }
  }

  function handleSpaceRenamed(name: string): void {
    setHostedSpace((current) => (current ? { ...current, name } : current));
    setDeployment((current) => (current ? { ...current, space_name: name } : current));
    // The open document's Home Screen title changes only when a fresh page
    // names it; keep the parsed page in step too, so adding it again right
    // after the rename does not offer the old name.
    syncPwaSpaceName(name);
    // The cached shell and manifest carry the old name; adding the Space to a
    // home screen again must read the new one.
    void clearPwaShellCache();
  }

  let hostedInvitationCountRead = 0;
  // Only a signed-in Subdomain Hosted Space reads the Space-origin count; a
  // Local Space, a SingleOrigin Space, and a signed-out page read nothing.
  async function refreshHostedInvitationCount(): Promise<void> {
    const read = ++hostedInvitationCountRead;
    const config = untrack(deployment);
    const accountId = untrack(() => shellState.account?.id ?? null);
    if (
      config === null ||
      accountId === null ||
      untrack(hostFallback) ||
      isLocalDeployment(config) ||
      config.address_mode !== "subdomain"
    ) {
      setHostedInvitationsPending(0);
      return;
    }
    const count = await fetchSpaceInvitationCount();
    if (read === hostedInvitationCountRead) setHostedInvitationsPending(count);
  }

  function refreshInvitationCountOnFocus(): void {
    void refreshHostedInvitationCount();
  }

  const isOperator = () =>
    !isLocalDeployment(deployment()) &&
    (shellState.account?.is_operator === true ||
      deployment()?.account?.is_operator === true ||
      settingsState.members.some(
        (member) => member.local_user_id === shellState.account?.id && member.is_operator,
      ));
  // The Console addresses this Account may open. A Local Deployment has none.
  const consoleLinks = (): ConsoleLinks | null => {
    const config = deployment();
    if (!config || isLocalDeployment(config)) return null;
    const account = consoleUrl(config, "account");
    const spaces = consoleUrl(config, "spaces");
    if (account === null || spaces === null) return null;
    // A Subdomain Space always has the received-invitation inbox; a
    // SingleOrigin Space declares it in its Console capabilities. The link
    // shows when the Account may open the inbox or has invitations waiting.
    const received =
      config.address_mode === "subdomain" || config.console?.invitations.received === true;
    const invitationsPending =
      config.address_mode === "subdomain"
        ? hostedInvitationsPending()
        : (config.console?.invitations.pending_count ?? 0);
    const invitations =
      received || invitationsPending > 0 ? consoleUrl(config, "invitations") : null;
    return {
      account,
      spaces,
      invitations,
      invitationsPending,
      admin: isOperator() ? consoleUrl(config, "admin") : null,
    };
  };

  // The Hosted Space this browser serves: the directory's name and the
  // deployment root it belongs to. The roster names it and the window title
  // follows it; a Local Space leaves this null and keeps the roster quiet.
  const [hostedSpace, setHostedSpace] = createSignal<{
    name: string | null;
    yourSpacesUrl: string;
  } | null>(null);
  // The Subdomain Space's pending invitations, read from the Space's own
  // origin for the Account menu's count.
  const [hostedInvitationsPending, setHostedInvitationsPending] = createSignal(0);
  // What the deployment says about itself: whether this origin is the root or
  // one Space's subdomain, and which entry the address bar asks for.
  const [deployment, setDeployment] = createSignal<DeploymentConfig | null>(null);
  // Whether the Space's Deployment serves public Pages, read from the Space's
  // own bootstrap before the session opens. A Page owner may offer a public
  // read-only link only where the Space serves one; until the bootstrap lands,
  // and on a Space built before the field, no public link is offered.
  const [publicPagesEnabled, setPublicPagesEnabled] = createSignal(false);
  // The signed-in Account's Host identity: which explicit sign-in factors the
  // Space holds. It decides whether the Desktop client may sign out without
  // locking a passwordless personal Local Space out, and the Account pane
  // reads the same identity instead of keeping a second copy.
  const [hostIdentity, setHostIdentity] = createSignal<HostMe | null>(null);
  // The Local desktop edition is one person's own Space: its views drop the
  // multi-human collaboration shell while keeping multi-Bot Groups and Boards.
  // A historical Local Space with other members, and every Hosted Deployment,
  // keep the full surfaces. The People read refreshes on member events, so the
  // posture moves live; until the first read lands, the workspace roster count
  // keeps the opening frame stable.
  // The Space's authoritative `solo_local` flag from `space_settings`. While
  // undefined (cold frame 1 before boot settles, or an N-1 Space that predates
  // the field), fall back to the local deployment + member count rule.
  const [serverSoloLocal, setServerSoloLocal] = createSignal<boolean | undefined>(undefined);
  function acceptSpaceSettings(space: Pick<SpaceSettings, "solo_local">): void {
    if (typeof space.solo_local === "boolean") setServerSoloLocal(space.solo_local);
  }
  const memberCount = () =>
    settingsState.usersStatus === "ready"
      ? settingsState.users.length
      : Math.max(chatState.users.length, settingsState.users.length);
  const soloLocal = () => {
    const authoritative = serverSoloLocal();
    if (authoritative !== undefined) return authoritative;
    return isSoloLocal(deployment(), memberCount());
  };
  // Signing out a no-password, no-passkey personal Local Space in the Desktop
  // app would leave no way back in; an external browser tab can still sign out
  // because the Desktop app reopens it.
  const lockedOutIfSignedOut = () =>
    lockedOutRule({
      soloLocal: soloLocal(),
      isDesktopClient: spacePageBridge() !== null,
      hasPassword: hostIdentity()?.has_password,
      hasPasskey: hostIdentity()?.has_passkey,
    });
  let hostIdentityRead = 0;
  // The non-reactive in-flight guard stays out of effect callbacks; the signal
  // exists so the Account-pane retry effect can observe a read settling.
  let hostIdentityInFlight = false;
  const [hostIdentityReading, setHostIdentityReading] = createSignal(false);
  async function readHostIdentity(): Promise<void> {
    if (hostIdentityInFlight) return;
    const read = ++hostIdentityRead;
    hostIdentityInFlight = true;
    setHostIdentityReading(true);
    try {
      const identity = await api.hostMe();
      if (read !== hostIdentityRead) return;
      setHostIdentity(identity);
    } catch {
      // A transient read failure keeps the identity already known: clearing it
      // would re-arm the fail-closed lockout and drop controls that worked a
      // moment ago. Only signing out clears the identity.
    } finally {
      hostIdentityInFlight = false;
      setHostIdentityReading(false);
    }
  }

  function acceptHostIdentity(identity: HostMe) {
    // A credential change is the newest word on the Account: invalidate any
    // read still in flight so a slow cold-start answer cannot overwrite it.
    hostIdentityRead += 1;
    setHostIdentity(identity);
  }

  function clearForSignedOut() {
    hostedSpaceRead += 1;
    hostIdentityRead += 1;
    invalidateSharedSettingsReads();
    setHostedSpace(null);
    setHostIdentity(null);
    setServerSoloLocal(undefined);
  }

  function resetHostedInvitationCount() {
    hostedInvitationCountRead += 1;
    setHostedInvitationsPending(0);
  }

  function invalidateComputers() {
    computersGeneration += 1;
  }

  // The Space-wide Settings reads and the record events other clients raise
  // for People and Providers. They live here, above the lazily loaded Settings
  // page, so a changed role, member list, or Model list still reaches the
  // shell while the dialog has never been opened (or is closed again), and
  // Settings shares the exact same monotonic counters when it is open.
  const [peopleEvents, setPeopleEvents] = createSignal(0);
  const [providerEvents, setProviderEvents] = createSignal(0);
  let peopleSyncRead = 0;
  let policiesSyncRead = 0;
  let desktopCapabilitySyncRead = 0;
  let invitationsSyncRead = 0;
  let providersSyncRead = 0;
  let defaultThinkingSyncRead = 0;

  function invalidateSharedSettingsReads(): void {
    peopleSyncRead += 1;
    policiesSyncRead += 1;
    desktopCapabilitySyncRead += 1;
    invitationsSyncRead += 1;
    providersSyncRead += 1;
    defaultThinkingSyncRead += 1;
  }

  function invalidateInvitations(): void {
    invitationsSyncRead += 1;
  }

  // A sign-out or account change retires every in-flight event read exactly
  // as the Settings page's cleanup did before these syncs moved above it.
  createEffect(
    () => shellState.account?.id ?? null,
    (account, previous) => {
      if (previous === undefined || account === previous) return;
      invalidateSharedSettingsReads();
    },
  );

  onCleanup(() => {
    computersGeneration += 1;
    hostedSpaceRead += 1;
    hostIdentityRead += 1;
    hostedInvitationCountRead += 1;
    invalidateSharedSettingsReads();
  });

  function applyMembers(members: Awaited<ReturnType<typeof api.spaceMembers>>): void {
    const users: User[] = members.map((member) => ({
      id: member.local_user_id,
      display_name: member.display_name,
      role: member.role === "owner" || member.role === "admin" ? member.role : "member",
      authenticator: member.has_authenticator,
    }));
    const me = untrack(() => shellState.account);
    const self = me ? users.find((known) => known.id === me.id) : undefined;
    const patch: Partial<SettingsState> = { members, users, usersStatus: "ready" };
    if (me && self && (me.role !== self.role || me.is_admin !== (self.role !== "member"))) {
      const isAdmin = self.role === "owner" || self.role === "admin";
      updateShell({ account: { ...me, role: self.role, is_admin: isAdmin } });
      if (!isAdmin) {
        invitationsSyncRead += 1;
        patch.adminComputers = [];
        patch.invitations = [];
        patch.invitationsStatus = "idle";
      }
    }
    updateSettings(patch);
  }

  async function syncSpacePolicies(): Promise<boolean> {
    const read = ++policiesSyncRead;
    updateSettings({ policiesStatus: "loading" });
    try {
      const space = await commands.command("space_settings");
      const resolved = await resolveDeployment(space);
      if (read !== policiesSyncRead) return false;
      acceptSpaceSettings(space);
      updateSettings({
        deployment: resolved,
        standingWorkPaused: space.standing_work_paused,
        allowPersonalProviders: space.allow_personal_providers ?? true,
        spaceSettingsLoaded: true,
        policiesStatus: "ready",
      });
      // The level belongs to the default Model, so it is read against the
      // Model list rather than from this policy answer alone.
      void syncDefaultThinking();
      return true;
    } catch {
      if (read === policiesSyncRead) updateSettings({ policiesStatus: "error" });
      return false;
    }
  }

  async function syncDesktopCapability(): Promise<void> {
    const read = ++desktopCapabilitySyncRead;
    try {
      const capabilities = await commands.command("computer_capabilities");
      if (read !== desktopCapabilitySyncRead) return;
      updateSettings({ computersCapability: capabilities });
    } catch {
      // The next Settings open reads the capability again.
    }
  }

  async function syncInvitations(): Promise<void> {
    const read = ++invitationsSyncRead;
    if (untrack(soloLocal)) {
      updateSettings({ invitations: [], invitationsStatus: "idle" });
      return;
    }
    if (untrack(() => shellState.account?.is_admin) !== true) {
      updateSettings({ invitations: [], invitationsStatus: "idle" });
      return;
    }
    updateSettings({ invitationsStatus: "loading" });
    try {
      const invitations = await api.spaceInvitations();
      if (read !== invitationsSyncRead) return;
      updateSettings({ invitations, invitationsStatus: "ready" });
    } catch {
      if (read === invitationsSyncRead) updateSettings({ invitationsStatus: "error" });
    }
  }

  async function readUsers(read: number): Promise<boolean> {
    try {
      const members = await api.spaceMembers();
      if (read !== peopleSyncRead) return false;
      applyMembers(members);
      return true;
    } catch {
      if (read === peopleSyncRead) updateSettings({ usersStatus: "error" });
      return false;
    }
  }

  // Members owns a Retry for its list alone. It must not turn that retry into
  // a policy or invitation read, nor publish those companion failures globally.
  async function syncUsers(): Promise<void> {
    const read = ++peopleSyncRead;
    updateSettings({ usersStatus: "loading" });
    await readUsers(read);
  }

  // A User joined, moved role, or an Admin changed the Space's settings or
  // Desktop quotas: the People list, the Space policies, the Desktop
  // capability, and an Admin's invitations read again. The signed-in Account
  // takes its own role from the same answer.
  async function syncPeople(readPolicies = true): Promise<void> {
    const read = ++peopleSyncRead;
    updateSettings({ usersStatus: "loading" });
    const readDeployment = readPolicies && untrack(() => settingsState.deployment) === null;
    if (readDeployment) await syncSpacePolicies();
    if (read !== peopleSyncRead) return;
    const usersLoaded = await readUsers(read);
    if (read !== peopleSyncRead) return;
    if (usersLoaded) {
      // The answer is in the store; let one settle turn pass so the invitation
      // read sees the Account role and member posture it just produced.
      await Promise.resolve();
      if (read !== peopleSyncRead) return;
    }
    // Refresh Space policies before invitations so `syncInvitations()` observes
    // the updated server `solo_local` posture. Each companion read owns its
    // status; a refused Users list does not suppress their independent
    // refreshes or Retry states.
    if (readPolicies && !readDeployment) {
      await syncSpacePolicies();
      if (read !== peopleSyncRead) return;
    }
    await Promise.all([
      readPolicies ? syncDesktopCapability() : Promise.resolve(),
      untrack(() => shellState.account?.is_admin === true) ? syncInvitations() : Promise.resolve(),
    ]);
  }

  async function syncDefaultThinking(): Promise<void> {
    const read = ++defaultThinkingSyncRead;
    try {
      const space = await commands.command("space_settings");
      if (read !== defaultThinkingSyncRead) return;
      acceptSpaceSettings(space);
      updateSettings({ defaultThinking: space.default_thinking ?? null });
    } catch {
      if (read === defaultThinkingSyncRead) updateSettings({ defaultThinking: null });
    }
  }

  // Another client changed a Provider or its Model list: the shell's lists
  // are read again so every Chat and Bot surface sees the same Models, even
  // when Settings is closed.
  async function syncProviders(): Promise<void> {
    const read = ++providersSyncRead;
    updateSettings({ providersStatus: "loading" });
    try {
      const [providers, models] = await Promise.all([
        commands.command("provider_list"),
        commands.command("model_list"),
      ]);
      if (read !== providersSyncRead) return;
      updateShell({ providers, models });
      updateSettings({ providersStatus: "ready" });
      void syncDefaultThinking();
    } catch {
      if (read === providersSyncRead) updateSettings({ providersStatus: "error" });
    }
  }

  const sharedSettingsReads: SharedSettingsReads = {
    refreshUsers: syncUsers,
    refreshPeople: syncPeople,
    refreshSpacePolicies: syncSpacePolicies,
    refreshDesktopCapability: syncDesktopCapability,
    refreshInvitations: syncInvitations,
    refreshProviders: syncProviders,
    refreshDefaultThinking: syncDefaultThinking,
    invalidateInvitations,
  };

  createEffect(
    () => peopleEvents(),
    (count, previous) => {
      if (previous !== undefined && count !== previous) void syncPeople();
    },
  );
  createEffect(
    () => providerEvents(),
    (count, previous) => {
      if (previous !== undefined && count !== previous) void syncProviders();
    },
  );

  return {
    hostedSpace,
    hostedInvitationsPending,
    deployment,
    setDeployment,
    publicPagesEnabled,
    setPublicPagesEnabled,
    setHostedSpace,
    hostIdentity,
    setHostIdentity,
    hostIdentityReading,
    readComputers,
    syncDesktopCapability,
    readHostedSpace,
    handleSpaceRenamed,
    refreshHostedInvitationCount,
    refreshInvitationCountOnFocus,
    isOperator,
    consoleLinks,
    memberCount,
    soloLocal,
    lockedOutIfSignedOut,
    readHostIdentity,
    acceptHostIdentity,
    acceptSpaceSettings,
    clearForSignedOut,
    resetHostedInvitationCount,
    invalidateComputers,
    sharedSettingsReads,
    peopleEvents,
    setPeopleEvents,
    providerEvents,
    setProviderEvents,
  };
}
