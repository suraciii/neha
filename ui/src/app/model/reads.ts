// The app's shared reads and the identity/account posture they produce:
// Computers, the Hosted Space name, pending invitations, the signed-in Host's
// identity factors, and the Console links/operator posture. Signals live here
// so the shell and Settings observe the same answers; writes stay with the
// app that owns the stores.
import { createSignal, untrack } from "solid-js";
import { type ConsoleLinks, fetchSpaceInvitationCount } from "@/app/shell/consoleLinks";
import type { ChatState } from "@/pages/chat";
import type { SettingsState } from "@/pages/settings";
import { lockedOutIfSignedOut as lockedOutRule } from "@/shared/account";
import type { Commands, Computer, DeploymentConfig, HostMe } from "@/shared/api";
import { api, consoleUrl, isLocalDeployment, isSoloLocal } from "@/shared/api";
import { spacePageBridge } from "@/shared/desktop";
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
  const memberCount = () =>
    settingsState.usersStatus === "ready"
      ? settingsState.users.length
      : Math.max(chatState.users.length, settingsState.users.length);
  const soloLocal = () => isSoloLocal(deployment(), memberCount());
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
    setHostedSpace(null);
    setHostIdentity(null);
  }

  function resetHostedInvitationCount() {
    hostedInvitationCountRead += 1;
    setHostedInvitationsPending(0);
  }

  function invalidateComputers() {
    computersGeneration += 1;
  }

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
    clearForSignedOut,
    resetHostedInvitationCount,
    invalidateComputers,
  };
}
