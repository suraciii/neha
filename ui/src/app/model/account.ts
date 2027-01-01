// Account, device, and settings actions that do not navigate by target: the
// device link's workspace entry, Bot Model writes, provider previews and
// connection tests, Settings shortcuts, signed-out/device session management,
// and leaving this browser's membership.

import { untrack } from "solid-js";
import type { ChatState } from "@/pages/chat";
import {
  requestComputerAdd,
  requestComputerDetail,
  requestModelConfig,
  type SettingsSection,
} from "@/pages/settings";
import {
  type Commands,
  consoleUrl,
  type DeploymentConfig,
  isLocalDeployment,
  type ProviderPreviewResult,
  type ProviderProtocol,
  type ProviderScope,
  type ProviderTestResult,
  type ThinkingLevel,
} from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import {
  clearPwaShellCache,
  clearQuotaDismissals,
  clearStoredDrafts,
  syncPwaSpaceName,
} from "@/shared/lib/browser";
import { browserLocation } from "@/shared/lib/navigation";
import type { Screen } from "./route";
import type { ShellState } from "./store";

export interface AccountActionsInputs {
  commands: Commands;
  chatState: ChatState;
  shellState: ShellState;
  updateChat: (patch: Partial<ChatState>) => void;
  updateSettings: (patch: Record<string, unknown>) => void;
  refreshBots: (options?: { retireMissing?: boolean }) => Promise<boolean>;
  botsGeneration: () => number;
  runDetails: { close: () => void };
  route: {
    screen: () => Screen;
    leaveSettingsTo: (next: Screen) => void;
  };
  openSettings: () => void;
  chooseSettingsSection: (section: SettingsSection | null) => void;
  enter: (account: NonNullable<ShellState["account"]>) => Promise<void>;
  leaveSession: () => void;
  deployment: () => DeploymentConfig | null;
  setPendingDeviceCode: (code: string | null | undefined) => void;
  settingsOpen: () => boolean;
  setSignOutError: (reason: unknown | null) => void;
}

export function createAccountActions(inputs: AccountActionsInputs) {
  const {
    commands,
    chatState,
    shellState,
    updateChat,
    updateSettings,
    refreshBots,
    botsGeneration,
    runDetails,
    route,
    openSettings,
    chooseSettingsSection,
    enter,
    leaveSession,
    deployment,
    setPendingDeviceCode,
    settingsOpen,
    setSignOutError,
  } = inputs;
  // Leaving the device page returns to the workspace; Sessions opens Settings
  // at Account, the one place that can end the sign-in the page just allowed.
  async function enterWorkspace(): Promise<void> {
    if (shellState.account === null) return;
    await enter(shellState.account);
  }

  function leaveDevice(): void {
    history.pushState({}, "", "/");
    setPendingDeviceCode(undefined);
    void enterWorkspace();
  }

  // Opens a Settings section, reusing the dialog when another section already
  // opened it (for example a shortcut inside the embedded Plugins page).
  function openSettingsSection(section: SettingsSection): void {
    if (!settingsOpen()) openSettings();
    chooseSettingsSection(section);
  }

  // A Chat's composer changes its Bot's Model in place. The record's event
  // replaces the page's Bot, so the write names only what changed; an absent
  // Model or level stays untouched and an explicit reset is a field of its own.
  async function saveChatBotModel(
    bot: string,
    model: string | null,
    thinking: ThinkingLevel | null,
  ): Promise<boolean> {
    // The write states the pair the reader chose. Diffing here would compare
    // against a roster that may still show the value before an earlier write,
    // so a quick A → B → A would look unchanged and leave B in the record.
    const patch: Record<string, unknown> = model === null ? { reset_model: true } : { model };
    if (thinking === null) patch.reset_thinking = true;
    else patch.thinking = thinking;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.command("bot_update", { bot, ...patch });
      // Any roster published from here on is newer than this write. If our own
      // read fails, the accepted pair is only shown while no newer snapshot
      // answered.
      const generationAfterWrite = botsGeneration();
      // Read the Bot back before answering: the composer then shows the
      // record's own value, and a later choice starts from it instead of the
      // optimistic pair still waiting for an event. A failed read still has
      // the accepted write, so the page shows the pair it just sent.
      const refreshed = await refreshBots({ retireMissing: false });
      if (!refreshed) {
        const active = chatState.activeBot;
        if (active !== null && active.id === bot && botsGeneration() === generationAfterWrite) {
          const written = { ...active, model, thinking };
          updateChat({
            activeBot: written,
            bots: chatState.bots.map((known) => (known.id === bot ? written : known)),
          });
        }
      }
      updateSettings({ managing: false });
      return true;
    } catch (reason) {
      updateSettings({ managing: false, manageError: reason });
      return false;
    }
  }

  async function previewProvider(input: {
    vendor?: string;
    baseUrl?: string;
    apiKey: string;
    protocol?: ProviderProtocol | null;
    metadataVendor?: string | null;
  }): Promise<ProviderPreviewResult> {
    return await commands.command("provider_preview", {
      ...(input.vendor ? { vendor: input.vendor } : {}),
      base_url: input.baseUrl ?? "",
      api_key: input.apiKey,
      ...(input.protocol ? { protocol: input.protocol } : {}),
      discover: true,
      ...(input.metadataVendor ? { metadata_vendor: input.metadataVendor } : {}),
    });
  }

  // First run probes a draft endpoint before spending the key on a connection.
  async function testProviderDraft(input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    model?: string;
  }): Promise<ProviderTestResult> {
    return await commands.command(
      "provider_test",
      {
        base_url: input.baseUrl,
        protocol: input.protocol,
        api_key: input.apiKey,
        ...(input.model ? { model: input.model } : {}),
      },
      60_000,
    );
  }

  // A Run that failed on its Model or Provider sends the reader to the one
  // place that can repair it. Run details and the Bot panel share the path.
  function openModelsSettings(model?: string, scope?: ProviderScope) {
    runDetails.close();
    openSettingsSection("models");
    if (typeof model === "string" && model.trim() !== "") {
      requestModelConfig(model, scope);
    }
  }

  // A Personal Model the member's own setup no longer serves sends that member
  // to the one place that can reconnect or restore it.
  function openPersonalModelsSettings() {
    runDetails.close();
    openSettingsSection("personal-models");
  }

  // An Approval Card's quiet footer opens Settings → Approvals, leaving the
  // waiting Run where it is.
  function openApprovalsSettings() {
    runDetails.close();
    openSettingsSection("approvals");
  }

  function openComputerPairing() {
    runDetails.close();
    openSettingsSection("computers");
    requestComputerAdd();
  }

  // A Bot's Tools page opens the Settings detail of the Computer the Bot runs
  // on, so the reader lands on that machine's own page instead of the list.
  function openComputerSettings(computer: string) {
    runDetails.close();
    openSettingsSection("computers");
    requestComputerDetail(computer);
  }

  async function openDeviceSessions(): Promise<void> {
    const config = deployment();
    if (config && !isLocalDeployment(config)) {
      const account = consoleUrl(config, "account");
      if (account !== null) {
        browserLocation.assign(account);
        return;
      }
    }
    history.pushState({}, "", "/");
    setPendingDeviceCode(undefined);
    await enterWorkspace();
    if (shellState.workspace !== "ready") return;
    untrack(() => {
      openSettingsSection("account");
    });
  }

  function openDeviceEntry(): void {
    route.leaveSettingsTo({ ...route.screen(), settings: false, section: null });
    history.pushState({}, "", "/device");
    setPendingDeviceCode(null);
  }

  async function signOutEverywhere(): Promise<boolean> {
    // A Space subdomain shares the account with the deployment root, so every
    // session is ended from the root's Account page.
    const config = deployment();
    if (config?.address_mode === "subdomain") {
      // The Space shell stays signed in and cached while the reader confirms
      // the global sign-out on the deployment's root Account page.
      browserLocation.assign(`${config.root_origin.replace(/\/$/, "")}/console/account`);
      return false;
    }
    updateSettings({ managing: true, manageError: null });
    try {
      await api.logout(true);
    } catch (reason) {
      if (!(reason instanceof ApiError) || reason.status !== 401) {
        updateSettings({ manageError: reason, managing: false });
        return false;
      }
    }
    leaveSession();
    return true;
  }

  // Leaves this client signed out, keeping the account's other sessions.
  function signOut(): void {
    if (shellState.account === null) return;
    const subdomain = deployment()?.address_mode === "subdomain";
    const root = deployment()?.root_origin.replace(/\/$/, "") ?? "";
    updateSettings({ managing: true, manageError: null });
    setSignOutError(null);
    const request = subdomain ? api.logoutSpace() : api.logout(false);
    void request
      .then(async () => {
        leaveSession();
        if (subdomain) {
          await clearPwaShellCache();
          browserLocation.assign(`${root}/console/spaces`);
        }
      })
      .catch(async (reason: unknown) => {
        // A Session that is already gone is signed out: finish the local
        // sign-out instead of reporting a refusal the reader cannot act on.
        if (reason instanceof ApiError && reason.status === 401) {
          leaveSession();
          if (subdomain) {
            await clearPwaShellCache();
            browserLocation.assign(`${root}/console/spaces`);
          }
          return;
        }
        updateSettings({
          managing: false,
          ...(settingsOpen() ? { manageError: reason } : {}),
        });
        setSignOutError(reason);
      });
  }

  // Leaving the Space ends this browser's membership. The root deployment
  // keeps the account, so the reader lands in Your Spaces; a Local Space has
  // no account left to keep and returns to its sign-in page.
  function completeSpaceLeave(outcome: "left" | "cleanup_pending"): void {
    clearStoredDrafts();
    clearQuotaDismissals();
    const root = deployment()?.root_origin;
    if (root && deployment()?.address_mode === "subdomain") {
      const destination = new URL("/console/spaces", root);
      if (outcome === "cleanup_pending") destination.searchParams.set("notice", "leave_pending");
      // Ending this Space's membership also ends the shell name cached on its
      // origin; wait for the delete so the navigation cannot cancel it.
      syncPwaSpaceName("Neha");
      void clearPwaShellCache().finally(() => browserLocation.assign(destination.href));
      return;
    }
    leaveSession();
    history.replaceState(null, "", "/login");
  }

  return {
    enterWorkspace,
    leaveDevice,
    saveChatBotModel,
    previewProvider,
    testProviderDraft,
    openModelsSettings,
    openPersonalModelsSettings,
    openApprovalsSettings,
    openComputerPairing,
    openComputerSettings,
    openDeviceSessions,
    openDeviceEntry,
    signOutEverywhere,
    signOut,
    completeSpaceLeave,
  };
}
