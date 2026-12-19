import {
  createEffect,
  createSignal,
  createStore,
  createTrackedEffect,
  Loading,
  lazy,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { createChatShell } from "@/app/chat/shell";
import { createChatSurfaces } from "@/app/chat/surfaces";
import ConnectRoute from "@/app/entry/ConnectRoute";
import DeviceRoute from "@/app/entry/DeviceRoute";
import SignedOutRoutes from "@/app/entry/SignedOutRoutes";
import { createPreferences } from "@/app/model/preferences";
import { createRecordFeed } from "@/app/model/record";
import { createRoute } from "@/app/model/route";
import { createRunDetailsOverlay } from "@/app/model/runDetailsOverlay";
import { createSession } from "@/app/model/session";
import { emptyShellState, type ShellState } from "@/app/model/store";
import BoardRequestsSheet from "@/app/shell/BoardRequestsSheet";
import Boot from "@/app/shell/Boot";
import ConnectHintBanner from "@/app/shell/ConnectHintBanner";
import { type ConsoleLinks, fetchSpaceInvitationCount } from "@/app/shell/consoleLinks";
import FaultBoundary from "@/app/shell/FaultBoundary";
import GroupSettingsSheet from "@/app/shell/GroupSettingsSheet";
import Offline from "@/app/shell/Offline";
import PageExpired from "@/app/shell/PageExpired";
import PaneResizer from "@/app/shell/PaneResizer";
import { createPaneWidths } from "@/app/shell/paneWidths";
import ReconnectNotice from "@/app/shell/ReconnectNotice";
import Roster from "@/app/shell/Roster";
import { BoardFormSheet, type BoardSection, BoardsPage, createBoardsStore } from "@/pages/boards";
import {
  AutomationsPage,
  attentionId,
  BotPanel,
  type BotPanelEntry,
  ChatPage,
  type ChatPageDeps,
  type ChatShellPorts,
  type ChatState,
  createChatRuntime,
  DeleteBotDialog,
  emptyChatState,
  RunDetailsView,
} from "@/pages/chat";
import { clearPendingPluginFocus, LibraryPage, requestPluginFocus } from "@/pages/library";
import { SearchPage } from "@/pages/search";
import {
  clearComputerAddRequest,
  emptySettingsState,
  mergeEntries,
  requestComputerAdd,
  SettingsPage,
  type SettingsState,
} from "@/pages/settings";
import { type VaultHead, VaultPage } from "@/pages/vault";
import { lockedOutIfSignedOut as lockedOutRule } from "@/shared/account";
import {
  ApiError,
  api,
  type Bot,
  type CatalogPreview,
  Commands,
  type Computer,
  computerOffersScreen,
  consoleUrl,
  type DeploymentConfig,
  deploymentFromSpaceBootstrap,
  deploymentFromSpaceSettings,
  type Group,
  type HostMe,
  isLocalDeployment,
  isSoloLocal,
  type ProviderPreviewResult,
  type ProviderProtocol,
  type ProviderTestResult,
  type SpaceBootstrap,
  spaceServesPublicPages,
  type TaskView,
  type ThinkingLevel,
} from "@/shared/api";
import {
  fragmentToken,
  normalizeDeviceCode,
  oauthErrorCode,
  returnToFromLocation,
  safeReturnTo,
} from "@/shared/authentication";
import { spacePageBridge } from "@/shared/desktop";
import { t, useCatalog } from "@/shared/i18n";
import { type ActionTarget, parseActionDsl } from "@/shared/lib/actionTarget";
import { computerDisplayName } from "@/shared/lib/computerIdentity";
import { lastKnownDeploymentMode, rememberDeploymentMode } from "@/shared/lib/deploymentMode";
import { messageFor } from "@/shared/lib/errors";
import { parseLandingQuery } from "@/shared/lib/landingTarget";
import { browserLocation, createHistoryDialog, isConsoleAddress } from "@/shared/lib/navigation";
import {
  browserConnectHintApplies,
  dismissBrowserConnectHint,
  takeBrowserConnectHint,
} from "@/shared/lib/pwa";
import { failureLooksLikeOfflineComputer } from "@/shared/lib/runFailure";
import { isSoloOwnerBoard, isSoloOwnerContainer } from "@/shared/lib/soloContainer";
import Banner from "@/shared/ui/Banner";
import PageViewer from "@/shared/ui/PageViewer";

const ConsoleApp = lazy(() => import("@/pages/console"));

export default function App() {
  const [chatState, setChatState] = createStore<ChatState>(emptyChatState());
  const [settingsState, setSettingsState] = createStore<SettingsState>(emptySettingsState());
  const [shellState, setShellState] = createStore<ShellState>(emptyShellState());
  // Writes one slice's fields. Solid 2's store setter takes an updater, so a
  // patch is assigned into the draft; the page slice owns the shape.
  function updateChat(patch: Partial<ChatState>) {
    setChatState((draft) => {
      Object.assign(draft, patch);
    });
  }
  function updateShell(patch: Partial<ShellState>) {
    setShellState((draft) => {
      Object.assign(draft, patch);
    });
  }

  // What a failed read or command says, in the User's words.
  const errorText = () => (shellState.error ? messageFor(shellState.error) : null);

  const commands = new Commands();
  const {
    updateSettings,
    readInFlightMode,
    writeInFlightMode,
    readApprovalMode,
    writeApprovalMode,
    writeReviewModel,
    refreshApprovalPreferences,
  } = createPreferences({
    commands,
    settings: () => settingsState,
    setSettings: setSettingsState,
  });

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

  let chatRuntime!: ReturnType<typeof createChatRuntime>;
  let recordFeed!: ReturnType<typeof createRecordFeed>;
  let session!: ReturnType<typeof createSession>;
  // The one-step device link belongs to the page until a decision. Keeping it
  // outside the settings store lets a signed-out browser sign in without losing
  // the code, while leaving the URL keeps nothing behind.
  const [pendingDeviceCode, setPendingDeviceCode] = createSignal<string | null | undefined>(
    undefined,
  );
  // The phone's /connect entry. It is read once from the address bar on entry:
  // the one-time pair nonce rides in the query, and a later history change is a
  // different visit. `undefined` means the route is not the page on screen.
  // Start it ready so the first render is the connect page, never the login
  // form behind it.
  const [connectPair, setConnectPair] = createSignal<string | null | undefined>(
    location.pathname.replace(/\/+$/, "") === "/connect"
      ? (new URLSearchParams(location.search).get("pair") ?? "").trim() || null
      : undefined,
  );
  // The one home-screen hint a successful browser connect leaves behind. It is
  // consumed on the first workspace render.
  const [homeConnectHint, setHomeConnectHint] = createSignal(false);
  // A sign-out refusal the roster keeps in sight. The account menu closes on
  // selection, so a failure written only to Settings would leave no feedback.
  const [signOutError, setSignOutError] = createSignal<unknown | null>(null);
  // A failed sign-out belongs to the session that saw it; leaving clears it.
  createEffect(
    () => shellState.account,
    () => {
      setSignOutError(null);
    },
  );
  // The shell's "Connect phone…" request: either the Local Space URL's
  // `#connect-phone` fragment or the menu event on an already-open page. Both
  // open Settings at Account and ask that pane to open its Connect phone
  // dialog; a signed-out page ignores the request.
  const [phoneConnectRequested, setPhoneConnectRequested] = createSignal(false);
  const [phoneConnectAutoOpen, setPhoneConnectAutoOpen] = createSignal(false);
  const [pendingDeleteBot, setPendingDeleteBot] = createSignal<Bot | null>(null);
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
  // The root fallback loads the Console lazily on demand, keeping it out
  // of the Space entry bundle.
  const [hostFallback, setHostFallback] = createSignal(false);

  // The device route owns the address bar until a decision. Reading it from the
  // URL on every history change keeps Back, Forward and a refresh on the page
  // the address bar names.
  function readDeviceRoute(): string | null | undefined {
    if (location.pathname !== "/device") return undefined;
    const params = new URLSearchParams(location.search);
    // `code` is canonical; `user_code` is the CLI's spelling and an alias.
    const code = (params.get("code") ?? params.get("user_code") ?? "").trim();
    return code === "" ? null : code;
  }

  // The connect entry is one page the server owns: the phone opens it before it
  // has a session, so the client renders it without booting the workspace.
  const atConnectRoute = () => location.pathname.replace(/\/+$/, "") === "/connect";

  // The pair nonce is read once per visit; a missing nonce still starts a code
  // the phone can have approved by typing it on the computer.
  function readConnectPair(): string | null {
    const pair = (new URLSearchParams(location.search).get("pair") ?? "").trim();
    return pair === "" ? null : pair;
  }

  // The shell opens a Local Space at `#connect-phone` for its menu's "Connect
  // phone…" entry. The fragment is one request: remove it so a refresh does not
  // repeat the dialog, and keep the request until the workspace says who is
  // signed in.
  function consumePhoneConnectDeepLink(): void {
    if (location.hash !== "#connect-phone") return;
    history.replaceState(history.state, "", `${location.pathname}${location.search}`);
    setPhoneConnectRequested(true);
  }

  const readDeviceRouteIntoState = () => {
    const previous = pendingDeviceCode();
    const next = readDeviceRoute();
    setPendingDeviceCode(next);
    if (previous !== undefined && next === undefined) void enterWorkspace();
  };

  // A Page the shell's own viewer shows: one a search result named whose
  // Chat, Group, and Board are all gone, so no surface of its own can open it.
  const [strayPage, setStrayPage] = createSignal<string | null>(null);
  // The route first: it owns the signals and history the chat runtime reads,
  // and the chat it asks for is the runtime created just below.
  const route = createRoute({
    chat: () => chatRuntime,
    chatState,
    boards: () => allBoards(),
    showPage: (page) => setStrayPage(page),
    shell: shellState,
    hostedSpaceName: () =>
      hostedSpace()?.name ??
      (!isLocalDeployment(deployment()) ? (deployment()?.space_name ?? null) : null),
    soloLocal,
    ready: () => session?.ready() ?? false,
  });
  const {
    isMobile,
    view,
    pluginsTab,
    setView,
    settingsOpen,
    searchOpen,
    settingsSection,
    newBotRequest,
    libraryEvents,
    libraryOpenings,
    taskEvents,
    boardEvents,
    boardContentEvents,
    boardOpenings,
    board,
    boardTask,
    navigationRevision,
    boardFocus,
    openBoard,
    openBoardTask,
    closeBoard,
    closeBoardTask,
    openGroupThread,
    clearBoardFocus,
    groupMembersRequest,
    openGroupMembersRequest,
    clearGroupMembersRequest,
    peopleEvents,
    providerEvents,
    computerEvents,
    ruleEvents,
    selectView,
    openPluginsTab,
    selectPluginsTab,
    isAdmin,
    restoreScreen,
    remember,
    screen,
    screenOf,
    openSettings,
    openSettingsLink,
    closeSettings,
    leaveSettingsTo,
    openSearch,
    closeSearch,
    openSearchResult,
    chooseSettingsSection,
    closeBotPanel,
  } = route;

  // The Boards the roster and the Boards surfaces share. It reads when the
  // signed-in workspace is ready and again on every Board event.
  const boards = createBoardsStore({
    commands,
    ready: () => shellState.workspace === "ready" && shellState.account !== null,
    events: boardEvents,
    taskEvents,
  });
  const [newBoardOpen, setNewBoardOpen] = createSignal(false);
  // The Group whose settings sheet is open, read once when the row menu opens
  // it so the sheet's fields start from that Group.
  const [groupSettings, setGroupSettings] = createSignal<Group | null>(null);
  const allBoards = () => [...boards.active(), ...boards.archived()];
  // A navigation token and the route snapshot it was taken at let an async
  // target drop its result once the reader has moved on. Every action and
  // session reset advances the generation; any route, surface, dialog, or
  // active conversation change also changes the snapshot.
  let navigationGeneration = 0;
  let appDisposed = false;
  let remoteAccessCall: Promise<string | null> | null = null;
  function navigationSnapshot(): string {
    const current = screen();
    return [
      String(navigationRevision()),
      current.chat ?? "",
      current.view,
      current.pluginsTab ?? "",
      current.settings ? "1" : "0",
      current.search ? "1" : "0",
      current.section ?? "",
      current.bot ?? "",
      current.board ?? "",
      current.boardTask ?? "",
    ].join("\u0000");
  }
  function beginNavigation(): number {
    navigationGeneration += 1;
    clearGroupMembersRequest();
    return navigationGeneration;
  }
  function navigationChrome(): string {
    const current = screen();
    return [
      String(navigationRevision()),
      current.pluginsTab ?? "",
      current.settings ? "1" : "0",
      current.search ? "1" : "0",
      current.section ?? "",
      current.bot ?? "",
      current.board ?? "",
      current.boardTask ?? "",
    ].join("\u0000");
  }
  function navigationStillCurrent(token: number, baseline: string): boolean {
    return (
      !appDisposed &&
      token === navigationGeneration &&
      navigationSnapshot() === baseline &&
      shellState.account !== null &&
      shellState.workspace === "ready"
    );
  }
  // Pending one-shot focus and add requests belong to one signed-in surface;
  // leaving that surface or the session drops them instead of replaying later.
  createEffect(
    () => settingsOpen(),
    (open, previous) => {
      if (previous === true && !open) {
        clearPendingPluginFocus();
        clearComputerAddRequest();
      }
    },
  );
  createEffect(
    () => view(),
    (next, previous) => {
      if (previous === "plugins" && next !== "plugins") clearPendingPluginFocus();
    },
  );
  // A Members-sheet request belongs to the Group active when it is consumed.
  // If the reader moves to another Chat first, drop the stale request instead
  // of opening it on a later return to that Group.
  createEffect(
    () => {
      const request = groupMembersRequest();
      if (!request) return null;
      return {
        request: request.request,
        group: request.group,
        active: chatState.activeGroup?.id ?? null,
        onSurface: view() === "chats" && !settingsOpen() && !searchOpen(),
      };
    },
    (pending) => {
      if (pending === null) return;
      if (pending.active !== pending.group || !pending.onSurface) clearGroupMembersRequest();
    },
  );
  const boardSummaries = () => {
    const summaries: Record<string, { working: boolean; openCount: number }> = {};
    for (const known of allBoards()) {
      const runs = chatState.runs[known.board]?.active;
      const runActive =
        runs !== undefined &&
        Object.values(runs).some((step) => step === "queued" || step === "running");
      summaries[known.board] = { working: runActive, openCount: 0 };
    }
    for (const task of boards.tasks()) {
      const summary = summaries[task.group];
      if (!summary) continue;
      if (task.state === "claimed") summary.working = true;
      if (task.state !== "completed" && task.state !== "canceled" && task.state !== "failed") {
        summary.openCount += 1;
      }
    }
    return summaries;
  };

  // The reader covers the mounted Chat or Bot panel without taking either out
  // of the tree, so both keep their tab, draft, and scroll while it is open.
  const runDetails = createRunDetailsOverlay({ isMobile });
  const paneWidths = createPaneWidths();
  // A Task's Card names the machine it runs on, and a machine owner may
  // answer its first-use card on the Boards page, so that page reads the
  // Computer list.
  createEffect(
    () => ["boards", "board", "all-tasks"].includes(view()),
    (boards) => {
      if (boards) void readComputers().catch(() => undefined);
    },
  );
  // Choosing another Chat or Group from the Roster is an explicit navigation
  // under the reader: the old Run belongs to the conversation being left.
  createEffect(
    () => `${chatState.activeChat?.id ?? ""}\0${chatState.activeGroup?.id ?? ""}`,
    (key, previous) => {
      if (previous === undefined || key === previous) return;
      runDetails.reset();
    },
  );

  // The route owns the shell view; the Chat shell derives what that view means
  // for setup, the conversation, the Bot panel and the frame classes.
  const libraryView = () => view() === "plugins";
  const boardSection = (): BoardSection | null =>
    view() === "boards"
      ? "boards"
      : view() === "all-tasks"
        ? "all-tasks"
        : view() === "board"
          ? "board"
          : null;
  const manageMcpCredentials = () => {
    leaveSettingsTo({
      ...screen(),
      view: "plugins",
      pluginsTab: "added",
      settings: false,
      section: null,
      bot: null,
    });
    openPluginsTab("added");
  };
  // The Vault section names the page it opens in a phone's Settings head; the
  // dialog reads this while the section owns the pane.
  const [vaultHead, setVaultHead] = createSignal<VaultHead | null>(null);
  const { needsSetup, showChat, showManage, chatView, chatSurface, shellClass } = createChatShell({
    chat: chatState,
    workspace: () => shellState.workspace,
    hasDefaultModel: () => shellState.models.some((model) => model.is_default),
    view,
  });

  // The chat runtime: the stores, the route it records into and the shell's
  // settings-management patch it writes through.
  chatRuntime = createChatRuntime({
    commands,
    readComputers,
    chatState,
    setChatState,
    updateChat,
    updateSettings,
    updateShell,
    view,
    setView,
    settingsOpen,
    searchOpen,
    isMobile,
    remember,
    screenOf,
    errorText,
    setLibraryEvents: route.setLibraryEvents,
    setPeopleEvents: route.setPeopleEvents,
    setProviderEvents: route.setProviderEvents,
    setComputerEvents: route.setComputerEvents,
    setTaskEvents: route.setTaskEvents,
    setBoardEvents: route.setBoardEvents,
    setBoardContentEvents: route.setBoardContentEvents,
    setRuleEvents: route.setRuleEvents,
    refreshApprovalPreferences: () => {
      if (!settingsOpen() || settingsSection() !== "approvals") return;
      void refreshApprovalPreferences().catch(() => {});
    },
    // Only a Board this page knows, or the Board it has open, owns the Board
    // content stream. A conversation the page has not read yet could be an
    // ordinary Chat or Group arriving before the workspace lists; those events
    // keep their normal preview, unread, File, and live Card handling.
    isBoardConversation: (conversation) =>
      board() === conversation || allBoards().some((known) => known.board === conversation),
    // A Group or Board the acting User alone belongs to shares a Chat's trust;
    // a second human member or a public role makes every answer one-time.
    isSoloOwnerContainer: (conversation, acting) => {
      const group =
        chatState.activeGroup?.id === conversation
          ? chatState.activeGroup
          : chatState.groups.find((known) => known.id === conversation);
      if (group) return isSoloOwnerContainer(group, acting);
      const known = allBoards().find((entry) => entry.board === conversation);
      return known !== undefined && isSoloOwnerBoard(known, acting);
    },
    activeBoardId: board,
    account: () => shellState.account,
    providers: () => shellState.providers,
    // The record feed is created just below, once this runtime exists: it owns
    // the subscription and workspace load and calls back into this runtime's fold.
    record: () => recordFeed,
    adoptVaultEntries: (entries) => {
      setSettingsState((draft) => {
        draft.vault = mergeEntries(entries, draft.vault);
      });
    },
  });
  recordFeed = createRecordFeed({
    ...chatRuntime.recordHooks,
    openBoard: (boardId, thread, message) => {
      openBoard(boardId, {
        focus: thread
          ? { task: thread, tab: "tasks" }
          : message
            ? { message, tab: "tasks" }
            : { tab: "tasks" },
      });
    },
  });

  const {
    activity,
    addRule,
    attentionEntries,
    digestAck,
    refreshAttention,
    backToList,
    chatProgress,
    chatStates,
    chatStatus,
    connectVendor,
    connectProvider,
    createBot,
    deleteBot,
    createGroup,
    updateGroupDetails,
    dropGrant,
    dropReadGrant,
    grantFolder,
    grantReadFolder,
    groupProgress,
    groupStates,
    groupWaitingOn,
    vendors,
    loadMutes,
    moveBotTo,
    notificationBusy,
    notificationMuted,
    setNotificationMuted,
    openBotChat,
    pageEvents,
    vaultEvents,
    botsGeneration,
    refreshBots,
    refreshComputers,
    refreshVault,
    saveMemory,
    removeMemory,
    removeRules,
    renameBot,
    saveBotDescription,
    saveBotInstructions,
    saveBotPicture,
    updateBotAccess,
    resetWorkspace,
    saveBotModel,
    setPrimaryBot,
    selectChat,
    setFullAccess,
    setResponseMode,
    setScreenOpen,
    openTakeover,
    selectGroup,
  } = chatRuntime;

  // The desktop shell's native notification opens the Conversation it names,
  // at the Message when the payload names one. A browser has no such bridge.
  createEffect(
    () => spacePageBridge()?.onNotificationOpen,
    (subscribe) => {
      if (subscribe === undefined) return;
      const stop = subscribe((target) => {
        const group = chatState.groups.find((known) => known.id === target.chat);
        const chat = chatState.chats.find((known) => known.id === target.chat);
        if (group) {
          selectView("chats");
          void selectGroup(group, null, target.message ?? null);
          return;
        }
        if (chat) {
          selectView("chats");
          void selectChat(chat, null, target.message ?? null);
          return;
        }
        const knownBoard = allBoards().find((known) => known.board === target.chat);
        if (knownBoard) {
          openBoard(knownBoard.board, {
            focus: target.message ? { message: target.message, tab: "tasks" } : { tab: "tasks" },
          });
          return;
        }
        void commands
          .command("board_show", { board: target.chat })
          .then((shown) => {
            if (shown && shown.standalone !== false) {
              openBoard(shown.board, {
                focus: target.message
                  ? { message: target.message, tab: "tasks" }
                  : { tab: "tasks" },
              });
            }
          })
          .catch(() => {});
      });
      return stop;
    },
  );

  // The session: the boot, the signed-in workspace and the leave path. It
  // clears the stores, the route and the runtime when the workspace ends.
  session = createSession({
    commands,
    chat: chatState,
    setChat: setChatState,
    settings: settingsState,
    setSettings: setSettingsState,
    shell: shellState,
    setShell: setShellState,
    chatRuntime,
    isMobile,
    restoreScreen,
    resetRoute: () => {
      navigationGeneration += 1;
      clearGroupMembersRequest();
      clearBoardFocus();
      clearPendingPluginFocus();
      clearComputerAddRequest();
      remoteAccessCall = null;
      route.reset();
    },
    resetBoards: () => {
      setNewBoardOpen(false);
      boards.reset();
    },
    deviceRouteOwnsScreen: () => readDeviceRoute() !== undefined,
  });
  const {
    ready,
    offline,
    setReady,
    authMode,
    authSecret,
    setAuthMode,
    setAuthSecret,
    boot: bootSpace,
    enter,
    leaveSession,
    outdated,
    retryWorkspace,
  } = session;

  // A credential Card offers the entries the User already holds. The Settings
  // read is lazy, so a waiting request pulls the Vault in as soon as it
  // appears instead of waiting for Settings to open.
  let vaultPulledForRequest = false;
  const requestWaits = (request: {
    saved?: boolean;
    declined?: boolean;
    granted_entry?: string | null;
    expired?: boolean;
  }): boolean =>
    request.saved !== true &&
    request.declined !== true &&
    request.granted_entry == null &&
    request.expired !== true;
  createEffect(
    () =>
      chatState.credentials.some(requestWaits) ||
      Object.values(chatState.requests).some(requestWaits),
    (waiting) => {
      if (!waiting) {
        vaultPulledForRequest = false;
        return;
      }
      if (vaultPulledForRequest) return;
      vaultPulledForRequest = true;
      void refreshVault();
    },
  );

  // The deployment decides which entry the page shows before the Space's own
  // session: a Space origin answers `/api/space/bootstrap` without touching
  // `/api/host/config`, a SingleOrigin Space then loads its Control Plane
  // config, and a multi-Space root reached via `index.html` falls through to
  // the lazy ConsoleApp.
  async function boot(): Promise<void> {
    session.setOffline(false);
    setReady(false);
    try {
      // `/connect` only exists on SingleOrigin: read Control Plane config
      // directly in one round trip and keep the offline-Local UX intact.
      if (atConnectRoute()) {
        try {
          const config = await api.deploymentConfig();
          setDeployment(config);
          updateSettings({ deployment: config });
          rememberDeploymentMode(config.deployment_mode);
          if (config.account !== null) {
            browserLocation.replace("/");
            return;
          }
          setReady(true);
          return;
        } catch {
          // The configuration is unavailable. The connect page is the phone's
          // entry: it renders from the view's own state without opening the
          // workspace's command socket, which would fail the same way.
          setReady(true);
          return;
        }
      }

      let bootstrap: SpaceBootstrap | null = null;
      try {
        bootstrap = await api.spaceBootstrap();
      } catch (reason) {
        if (!(reason instanceof ApiError) || (reason.status !== 404 && reason.status !== 503)) {
          session.setOffline(true);
          setReady(true);
          return;
        }
      }
      setPublicPagesEnabled(spaceServesPublicPages(bootstrap));

      if (bootstrap !== null && bootstrap.address_mode === "subdomain") {
        const derived = deploymentFromSpaceBootstrap(bootstrap, location.origin);
        setDeployment(derived);
        updateSettings({ deployment: derived });
        rememberDeploymentMode(bootstrap.deployment_mode);
        setHostFallback(false);
        if (location.pathname === "/device" || location.pathname === "/space-invite") {
          browserLocation.replace(
            `${bootstrap.root_origin.replace(/\/$/, "")}${location.pathname}${location.search}${location.hash}`,
          );
          return;
        }
        await bootSpace();
        return;
      }

      let config: DeploymentConfig;
      try {
        config = await api.deploymentConfig();
      } catch (reason) {
        if (bootstrap === null && reason instanceof ApiError && reason.status === 404) {
          // N-1 Subdomain Space that predates `/api/space/bootstrap` and has no
          // `/api/host/config`: fail closed on `/device` without opening a
          // throwaway WebSocket probe, and boot the Space on normal routes.
          if (location.pathname === "/device") {
            session.setOffline(true);
            setReady(true);
            return;
          }
          await bootSpace();
          try {
            const spaceSettings = await commands.command("space_settings");
            const derived = deploymentFromSpaceSettings(spaceSettings, location.origin);
            setDeployment(derived);
            updateSettings({ deployment: derived });
            setHostFallback(false);
            if (derived.address_mode === "subdomain" && location.pathname === "/space-invite") {
              browserLocation.replace(
                `${derived.root_origin.replace(/\/$/, "")}${location.pathname}${location.search}${location.hash}`,
              );
              return;
            }
          } catch {
            // Settings stay unavailable; the Space still serves its own pages.
          }
          return;
        }
        session.setOffline(true);
        setReady(true);
        return;
      }

      setDeployment(config);
      updateSettings({ deployment: config });
      rememberDeploymentMode(config.deployment_mode);
      const atDeploymentRoot = config.root_origin.replace(/\/$/, "") === location.origin;
      // A Local Space has no Console: an entry from an earlier release, or a
      // bookmark to a Hosted address, still reaches this Space's shell, which
      // puts the reader back on the Space root rather than on a page that never
      // shows there. A Hosted root keeps its Console addresses.
      if (atDeploymentRoot && isLocalDeployment(config) && isConsoleAddress(location.pathname)) {
        history.replaceState(null, "", "/");
      }
      if (
        atDeploymentRoot &&
        (config.ux_mode === "multi" ||
          (config.initialized && config.default_space_id === null) ||
          (!isLocalDeployment(config) && isConsoleAddress(location.pathname)))
      ) {
        // A rolling upgrade can still serve a Space entry for a Console path;
        // load its copy before the lazy Console takes the page.
        await useCatalog("console").catch(() => undefined);
        setHostFallback(true);
        // A root return names the Space to enter after signing in (`?space=`).
        // Keep that address and its query for the Console to consume instead
        // of replacing it with a plain Your Spaces entry.
        if (
          location.pathname === "/" &&
          new URLSearchParams(location.search).get("space") === null
        ) {
          history.replaceState(null, "", "/console/spaces");
        }
        setReady(true);
        return;
      }
      setHostFallback(false);
      if (!config.initialized) {
        if (location.pathname !== "/setup") history.replaceState(null, "", "/setup");
        setAuthMode("setup");
        setReady(true);
        return;
      }
      if (location.pathname === "/setup") {
        history.replaceState(null, "", "/");
        setAuthMode("login");
      }
      const returnTo = returnToFromLocation();
      // A failed Provider sign-in answers on `/login` with the reason and where
      // the visitor was going. Rewriting the address would swallow both, so
      // only a signed-in visitor, or a page with no failure to explain, leaves
      // `/login` for the value it carries.
      if (
        returnTo !== "" &&
        location.pathname === "/login" &&
        (config.account !== null || oauthErrorCode() === null)
      ) {
        history.replaceState(null, "", returnTo);
        syncEntryRoute();
        const returnedPath = new URL(location.href).pathname;
        if (returnedPath === "/device") setPendingDeviceCode(readDeviceRoute());
        if (
          returnedPath === "/space-invite" ||
          returnedPath === "/register" ||
          returnedPath === "/reset"
        ) {
          setReady(true);
          return;
        }
      }
      if (location.pathname === "/device") setPendingDeviceCode(readDeviceRoute());
      if (
        location.pathname === "/space-invite" ||
        location.pathname === "/register" ||
        location.pathname === "/reset"
      ) {
        setReady(true);
        return;
      }
      await bootSpace();
    } catch {
      setReady(true);
      session.setOffline(true);
    }
  }

  // A signed-in entry returns to the workspace, not to the page the browser
  // still shows: /login and /setup hold no content once the sign-in lands.
  function afterAuthed(): void {
    if (location.pathname === "/login" || location.pathname === "/setup") {
      history.replaceState(null, "", "/");
    }
    void boot();
  }

  // An approved phone connect already owns its Session cookie, and the view
  // leaves this entry for the workspace itself; this entry has no shell to boot.
  function afterConnect(): void {
    // The approved view replaces the page with the workspace.
  }

  // The roster's own notices, above its list. They stay there on every
  // viewport: a wide window that auto-opens the Primary Bot has no empty home
  // surface left to hold them.
  function homeBanner() {
    return (
      <>
        <Show when={signOutError()} keyed>
          {(reason) => (
            <Banner tone="error" onDismiss={() => setSignOutError(null)}>
              {t("roster.signOut.failed", { reason: messageFor(reason) })}
            </Banner>
          )}
        </Show>
        <Show when={homeConnectHint()}>
          <ConnectHintBanner
            onDismiss={() => {
              dismissBrowserConnectHint();
              setHomeConnectHint(false);
            }}
          />
        </Show>
      </>
    );
  }

  // The device link asks the signed-out browser to sign in first. Once the
  // deployment is known and no Account is signed in, the code moves into
  // return_to so the sign-in returns to the approval page.
  createEffect(
    () =>
      ready() && !session.offline() && deployment() !== null && shellState.account === null
        ? pendingDeviceCode()
        : undefined,
    (code) => {
      if (code === undefined) return;
      const normalized = code === null ? "" : normalizeDeviceCode(code);
      const target = `/device${normalized === "" ? "" : `?code=${encodeURIComponent(normalized)}`}`;
      history.replaceState(null, "", `/login?return_to=${encodeURIComponent(target)}`);
      setPendingDeviceCode(undefined);
      setAuthMode("login");
    },
  );

  // First run needs the catalog even when the Space already has a Provider
  // without a default Model, or when the Primary Bot exists in-chat before any
  // Provider is connected (Admins connect Space Providers; Members may connect
  // a Personal Provider).
  createEffect(
    () =>
      [
        shellState.workspace === "ready" && !shellState.models.some((model) => model.is_default),
        shellState.account !== null,
      ] as const,
    ([needsModel, signedIn]) => {
      if (needsModel && signedIn) void chatRuntime.loadVendors();
    },
  );

  // The composer reads the User's sending preference from the first Chat, not
  // only after Settings opened. A reconnect reads it again, so a change made
  // on another client reaches this one.
  createEffect(
    () => ready() && shellState.account !== null && pendingDeviceCode() === undefined,
    (signedIn) => {
      if (!signedIn) return;
      void readInFlightMode().catch(() => {
        // A failed read keeps the default the composer already shows.
      });
      void readApprovalMode().catch(() => {
        // A failed read keeps the default the Settings section shows.
      });
    },
  );

  // The same entry reads the Hosted Space, so the roster names it before the
  // reader opens Settings. Signing out forgets the Space with the session.
  createEffect(
    () => (pendingDeviceCode() === undefined ? (shellState.account?.id ?? null) : null),
    (account) => {
      if (account === null) {
        // A read that started for the Account that just left must not answer
        // for the next one.
        hostedSpaceRead += 1;
        hostIdentityRead += 1;
        setHostedSpace(null);
        setHostIdentity(null);
        // The reader belongs to the Account that opened it; signing out or an
        // expired session drops it before another Account can see it.
        runDetails.reset();
        return;
      }
      void readHostedSpace();
      void readHostIdentity();
    },
  );

  // Opening the Account pane with no identity yet retries the read once: a
  // transient failure at cold start must not leave the fail-closed lockout and
  // the credential controls hidden for the whole visit. A cold read that is
  // still in flight when the pane opens answers on its own; if it fails, the
  // reactive reading state brings the effect back and the pane still retries
  // once. One retry per pane visit, reset by closing the pane or learning an
  // identity, so a repeatedly failing read never loops.
  let hostIdentityRetryForPane = false;
  createEffect(
    () =>
      [
        settingsOpen() && settingsSection() === "account" && isLocalDeployment(deployment()),
        shellState.account?.id ?? null,
        hostIdentity(),
        hostIdentityReading(),
      ] as const,
    ([paneOpen, account, identity, reading]) => {
      if (!paneOpen || account === null) {
        hostIdentityRetryForPane = false;
        return;
      }
      if (identity !== null) {
        hostIdentityRetryForPane = false;
        return;
      }
      if (reading || hostIdentityRetryForPane) return;
      hostIdentityRetryForPane = true;
      void readHostIdentity();
    },
  );

  // The Subdomain Space's pending count refreshes with the signed-in Account
  // and each time the window regains focus, so an inbox answered on the root
  // or in another tab reaches the Account menu.
  createEffect(
    () =>
      [
        shellState.workspace === "ready" && !hostFallback() ? deployment() : null,
        shellState.workspace === "ready" && !hostFallback()
          ? (shellState.account?.id ?? null)
          : null,
      ] as const,
    ([config, accountId]) => {
      if (config === null || accountId === null) {
        hostedInvitationCountRead += 1;
        setHostedInvitationsPending(0);
        return;
      }
      void refreshHostedInvitationCount();
    },
  );

  // A phone that connected just now offers the home-screen hint on its first
  // workspace render. Taking the mark consumes it, so it is shown once per
  // connect; a dismissal is remembered on the device, and a page that is
  // already installed or may already notify gets no banner.
  createEffect(
    () => [shellState.workspace, shellState.account?.id ?? null] as const,
    ([workspace, account]) => {
      if (workspace !== "ready" || account === null) return;
      const pending = takeBrowserConnectHint();
      if (pending && browserConnectHintApplies()) setHomeConnectHint(true);
    },
  );

  // A new Board opened from Chat or Roster reads the Computers the Board form
  // describes, so a Local Bot's collaboration note is known before it is added.
  createEffect(
    () => newBoardOpen(),
    (open) => {
      if (open) void readComputers().catch(() => undefined);
    },
  );

  // The shell's "Connect phone…" request waits for the signed-in workspace,
  // then opens Settings at Account, where the phone dialog lives. A signed-out
  // page has no account to connect and drops the request.
  createEffect(
    () => [phoneConnectRequested(), ready(), offline(), shellState.account?.id ?? null] as const,
    ([requested, isReady, isOffline, account]) => {
      if (!requested || !isReady || isOffline) return;
      setPhoneConnectRequested(false);
      if (account === null) return;
      // Opening the surface reads the route's current screen; this one-shot
      // request must not reopen Settings when those values move.
      untrack(() => {
        openSettings();
        chooseSettingsSection("account");
      });
      // A repeated request while the Account pane is already open still has to
      // reopen the dialog, so drop the flag and raise it once this update lands.
      setPhoneConnectAutoOpen(false);
      queueMicrotask(() => setPhoneConnectAutoOpen(true));
    },
  );

  // The auto-open is one dialog, not a permanent state: leaving Settings or its
  // Account pane forgets it, so the next visit starts closed.
  createEffect(
    () => [settingsOpen(), settingsSection()] as const,
    ([open, section]) => {
      if (!open || section !== "account") setPhoneConnectAutoOpen(false);
    },
  );

  // The title reads the waiting Bots, so it starts after the runtime exists.
  route.start();

  // A Console card's "Space settings" link lands on `/settings/<section>`. Once
  // the boot has put the workspace on screen, the address becomes two steps —
  // the Space root under the dialog — so Back leaves the dialog for the root,
  // and the URL names the pane the link asked for. Read once: a later history
  // move is a different visit.
  let settingsLinkRead = false;
  createTrackedEffect(() => {
    if (settingsLinkRead) return;
    if (!ready() || offline() || shellState.account === null) return;
    const section = route.settingsSectionAtAddress();
    if (section === null) return;
    settingsLinkRead = true;
    route.openSettingsLink(section);
  });

  // An invite landing or a WeChat deep link opens its target once the signed-in
  // workspace has loaded, then strips the one-shot query so a reload never
  // replays it. A missing or unauthorized target stays quietly at the root.
  let startupTargetRead = false;
  createTrackedEffect(() => {
    if (startupTargetRead) return;
    if (!ready() || session.offline() || hostFallback()) return;
    if (shellState.workspace !== "ready" || shellState.account === null) return;
    if (pendingDeviceCode() !== undefined || connectPair() !== undefined) return;
    const params = new URLSearchParams(location.search);
    const landing = params.get("landing");
    const action = params.get("action");
    if (landing === null && action === null) return;
    startupTargetRead = true;
    params.delete("landing");
    params.delete("action");
    const rest = params.toString();
    history.replaceState(
      history.state,
      "",
      `${location.pathname}${rest === "" ? "" : `?${rest}`}${location.hash}`,
    );
    const target = parseLandingQuery(landing);
    if (target !== null) {
      void openLandingTarget(target);
      return;
    }
    const parsed = action === null ? null : parseActionDsl(action);
    if (parsed !== null) void openActionTarget(parsed);
  });

  // The address bar names the entry the page shows. Reading it on every
  // history change keeps Back, Forward and a refresh on the page it names.
  function syncEntryRoute(): void {
    const path = location.pathname.replace(/\/+$/, "") || "/";
    setAuthSecret(fragmentToken());
    if (path === "/setup") setAuthMode("setup");
    else if (path === "/reset") setAuthMode("reset");
    else if (path === "/space-invite") setAuthMode("space-invite");
    else if (path === "/register") setAuthMode("register");
    else setAuthMode("login");
  }

  onSettled(() => {
    consumePhoneConnectDeepLink();
    if (atConnectRoute()) setConnectPair(readConnectPair());
    setPendingDeviceCode(readDeviceRoute());
    syncEntryRoute();
    window.addEventListener("popstate", readDeviceRouteIntoState);
    window.addEventListener("popstate", syncEntryRoute);
    window.addEventListener("focus", refreshInvitationCountOnFocus);
    void boot();
  });

  // A Local Computer pairing started from the native menu arrives here as its
  // one-use code. This signed-in Space page owns the server approval, so the
  // shell can finish the pairing without exposing its token or polling secret.
  onSettled(() => {
    const bridge = spacePageBridge();
    if (!bridge?.onLocalComputerCode) return;
    return bridge.onLocalComputerCode(({ code }) => {
      if (typeof code !== "string" || code === "") return;
      void commands
        .command("computer_add", { code })
        .then(() => {
          // An open Settings section reads the list again; it owns the
          // permission wording for the Computer that just appeared.
          window.dispatchEvent(new CustomEvent("neha-computers-changed"));
        })
        .catch((error) => {
          console.warn("The Local Computer pairing could not be approved:", error);
        });
    });
  });

  // The shell's "Connect phone…" menu opens this Settings pane on a page that
  // is already showing the Space. A signed-out or non-Local page ignores it.
  onSettled(() => {
    const bridge = spacePageBridge();
    if (!bridge?.onOpenPhoneConnect) return;
    return bridge.onOpenPhoneConnect(() => setPhoneConnectRequested(true));
  });

  onCleanup(() => {
    computersGeneration += 1;
    appDisposed = true;
    navigationGeneration += 1;
    remoteAccessCall = null;
    clearGroupMembersRequest();
    clearBoardFocus();
    clearPendingPluginFocus();
    clearComputerAddRequest();
    chatRuntime.dispose();
    void commands.close();
    window.removeEventListener("popstate", readDeviceRouteIntoState);
    window.removeEventListener("popstate", syncEntryRoute);
    window.removeEventListener("focus", refreshInvitationCountOnFocus);
  });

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

  // First run previews inherit the same read-only answers Settings uses: a
  // catalog vendor's Models and an endpoint's discovery. Neither writes.
  async function previewCatalog(
    vendor: string,
    protocol: ProviderProtocol | null,
  ): Promise<CatalogPreview> {
    return await commands.command("catalog_show", {
      vendor,
      ...(protocol === null ? {} : { protocol }),
    });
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
  function openModelsSettings() {
    runDetails.close();
    openSettings();
    chooseSettingsSection("models");
  }

  // An Approval Card's quiet footer opens Settings → Approvals, leaving the
  // waiting Run where it is.
  function openApprovalsSettings() {
    runDetails.close();
    openSettings();
    chooseSettingsSection("approvals");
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
      openSettings();
      chooseSettingsSection("account");
    });
  }

  function openDeviceEntry(): void {
    leaveSettingsTo({ ...route.screen(), settings: false, section: null });
    history.pushState({}, "", "/device");
    setPendingDeviceCode(null);
  }

  async function signOutEverywhere(): Promise<boolean> {
    // A Space subdomain shares the account with the deployment root, so every
    // session is ended from the root's Account page.
    if (deployment()?.address_mode === "subdomain") {
      browserLocation.assign(`${deployment()?.root_origin.replace(/\/$/, "")}/console/account`);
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
      .then(() => {
        leaveSession();
        if (subdomain) browserLocation.assign(`${root}/console/spaces`);
      })
      .catch((reason: unknown) => {
        // A Session that is already gone is signed out: finish the local
        // sign-out instead of reporting a refusal the reader cannot act on.
        if (reason instanceof ApiError && reason.status === 401) {
          leaveSession();
          if (subdomain) browserLocation.assign(`${root}/console/spaces`);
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
    const root = deployment()?.root_origin;
    if (root && deployment()?.address_mode === "subdomain") {
      const destination = new URL("/console/spaces", root);
      if (outcome === "cleanup_pending") destination.searchParams.set("notice", "leave_pending");
      browserLocation.assign(destination.href);
      return;
    }
    leaveSession();
    history.replaceState(null, "", "/login");
  }

  // Opens one Bot's Desktop from Settings: its Chat first, then the Screen the
  // Computer offers. The Chat runtime closes the Screen when the Chat changes,
  // so the Screen opens after that read lands.
  async function openDesktop(botId: string): Promise<void> {
    const bot = chatState.bots.find((known) => known.id === botId);
    if (!bot) return;
    await openBotChat(bot, {
      leaveSettingsTo: (chat) =>
        leaveSettingsTo({
          chat: chat.id,
          view: "chats",
          settings: false,
          search: false,
          section: null,
          bot: null,
        }),
    });
    if (chatState.activeChat?.bot === bot.id && computerOffersScreen(chatState.activeComputer)) {
      setScreenOpen(true);
    }
  }

  const [botEntry, setBotEntry] = createSignal<BotPanelEntry>("info");
  function openBotPanel(bot: Bot, tab: BotPanelEntry = "info") {
    route.rememberBotOrigin();
    setBotEntry(tab);
    chatRuntime.openBotPanel(bot);
  }

  // Explicit management entry points open the Bot's Chat before its settings.
  async function openBotDetails(bot: Bot, tab: BotPanelEntry = "info"): Promise<void> {
    setView("chats");
    await openBotChat(bot);
    if (chatState.activeChat?.bot === bot.id) openBotPanel(chatState.activeBot ?? bot, tab);
  }

  function requestDelete(bot: Bot): void {
    setPendingDeleteBot(bot);
  }

  // A failed surface must not strand the reader: Close clears the surface that
  // threw and returns to the neutral main area, where another Chat can open.
  function closeMainSurface(): void {
    // The reader is a surface over the main area, so it has to leave before the
    // boundary rerenders the Chat; a persistent failure in it would otherwise
    // reopen the same alert.
    runDetails.reset();
    closeSearch();
    closeSettings();
    selectView("chats");
    backToList();
  }

  function deleteComputerName(bot: Bot): string | null {
    const known =
      chatState.computers.find((computer) => computer.id === bot.computer) ??
      (chatState.pageComputer?.id === bot.computer ? chatState.pageComputer : null) ??
      (chatState.activeComputer?.id === bot.computer ? chatState.activeComputer : null);
    if (!known) return null;
    return computerDisplayName(known, chatState.computers);
  }

  function nextPrimaryAfter(bot: Bot): Bot | null {
    const owner = shellState.account;
    if (!owner) return null;
    return chatState.bots.find((known) => known.owner === owner.id && known.id !== bot.id) ?? null;
  }

  // What a failed management command says, in the User's words.
  const manageErrorText = () =>
    settingsState.manageError ? messageFor(settingsState.manageError) : null;
  // A Space with no Provider or no default Model has nothing a new Bot can run
  // with, and the client creates no Bot before one exists.
  const canCreateBot = () =>
    shellState.providers.length > 0 && shellState.models.some((model) => model.is_default);
  // A Task opened from anywhere: a Group Task opens its Group and Thread; a
  // standalone Board Task opens its Board and then the Task's Thread.
  async function openTaskTarget(
    groupId: string,
    taskId: string,
    thread: string,
    options: { replace?: boolean } = {},
  ) {
    const group = chatState.groups.find((known) => known.id === groupId);
    if (!group) {
      // A standalone Board's Task opens in its Board first, then the Task's
      // Thread as a second phone step. Back returns to the Board's Tasks, not
      // all the way to the All Tasks list.
      openBoard(groupId, { replace: options.replace });
      openBoardTask(taskId, { replace: options.replace });
      return;
    }
    setView("chats");
    const next: Parameters<typeof remember>[0] = {
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    };
    if (options.replace === true && isMobile()) {
      // A surface change replaces the dialog's entry instead of stacking a
      // step over the marker Back would reopen.
      history.replaceState(next, "");
    } else {
      remember(next);
    }
    await selectGroup(group);
    openGroupThread(group.id, thread);
  }
  async function openTask(task: TaskView) {
    await openTaskTarget(task.group, task.task, task.thread);
  }

  // Opens a Board named by an action Card or an invite landing. A Board the
  // loaded list does not name yet is confirmed through `board_show` first, so
  // an unreadable or missing target leaves the page where it was.
  async function openBoardTarget(
    boardId: string,
    options: { share?: boolean; quiet?: boolean } = {},
  ): Promise<string | null> {
    const token = beginNavigation();
    const baseline = navigationSnapshot();
    // An already-open Board keeps its Thread when a share or view target lands
    // on it, so the Card that opened the sheet stays reachable.
    const opened = board() === boardId ? boardTask() : null;
    const focus = {
      ...(options.share === true ? { openShare: true } : {}),
      ...(opened === null ? {} : { task: opened }),
    };
    const hasFocus = Object.keys(focus).length > 0;
    if (allBoards().some((known) => known.board === boardId)) {
      openBoard(boardId, hasFocus ? { focus } : undefined);
      return null;
    }
    try {
      const shown = await commands.command("board_show", { board: boardId });
      if (!navigationStillCurrent(token, baseline)) return null;
      if (shown && shown.standalone !== false) {
        openBoard(shown.board ?? boardId, hasFocus ? { focus } : undefined);
        return null;
      }
    } catch {
      // A move made while the read was in flight owns the screen now.
      if (!navigationStillCurrent(token, baseline)) return null;
    }
    return options.quiet === true ? null : t("action.targetUnavailable");
  }

  // Opens a Group named by an action Card or an invite landing. Opening the
  // Members sheet requests it from the route after the Group is active, so an
  // already-open Group still responds.
  async function openGroupTarget(
    groupId: string,
    options: { members?: boolean; quiet?: boolean } = {},
  ): Promise<string | null> {
    const group = chatState.groups.find((known) => known.id === groupId);
    if (!group) {
      return options.quiet === true ? null : t("action.targetUnavailable");
    }
    clearGroupMembersRequest();
    setView("chats");
    remember({
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
    });
    const selected = selectGroup(group, null, null);
    // The Chat store applies its active-Group switch in the same batch, so the
    // baseline here records the surrounding route chrome and the check after
    // the read asks that the Group on screen is still the one this target
    // named. A later move to another Chat, Group, view, or dialog cancels it.
    const token = beginNavigation();
    const chrome = navigationChrome();
    await selected;
    if (
      appDisposed ||
      token !== navigationGeneration ||
      chrome !== navigationChrome() ||
      shellState.account === null ||
      shellState.workspace !== "ready" ||
      view() !== "chats" ||
      chatState.activeGroup?.id !== group.id
    ) {
      return null;
    }
    if (options.members === true) openGroupMembersRequest(group.id);
    return null;
  }

  // The desktop shell opens Local Remote Access in its own secure window. A
  // refusal, rejection, or missing shell all answer with the same honest
  // desktop-only reminder; a second click shares the pending call.
  function openRemoteAccess(): Promise<string | null> {
    if (remoteAccessCall !== null) return remoteAccessCall;
    const bridge = spacePageBridge();
    const open = bridge?.spaceOpenRemoteAccess;
    if (bridge === null || typeof open !== "function") {
      return Promise.resolve(t("action.remoteAccess.desktopOnly"));
    }
    let call!: Promise<string | null>;
    call = (async () => {
      try {
        const answer = await Promise.resolve(open.call(bridge));
        return answer?.ok === true ? null : t("action.remoteAccess.desktopOnly");
      } catch {
        return t("action.remoteAccess.desktopOnly");
      } finally {
        if (remoteAccessCall === call) remoteAccessCall = null;
      }
    })();
    remoteAccessCall = call;
    return call;
  }

  // Navigates one action Card or startup deep link. Every target only opens a
  // surface or dialog; nothing here submits a write.
  function openActionTarget(target: ActionTarget): Promise<string | null> | string | null {
    beginNavigation();
    switch (target.kind) {
      case "settings": {
        if (target.section === "account") {
          const accountUrl = consoleUrl(deployment(), "account");
          if (accountUrl !== null) {
            browserLocation.assign(accountUrl);
            return null;
          }
        }
        if (target.add === true) requestComputerAdd();
        openSettingsLink(target.section);
        return null;
      }
      case "remote_access":
        return openRemoteAccess();
      case "plugins": {
        if ("plugin" in target && target.plugin !== undefined) {
          requestPluginFocus(target.plugin);
          openPluginsTab("added");
          return null;
        }
        openPluginsTab("tab" in target && target.tab !== undefined ? target.tab : "discover");
        return null;
      }
      case "automations":
        selectView("automations");
        return null;
      case "board":
        return openBoardTarget(target.board_id, { share: target.open === "share" });
      case "group":
        return openGroupTarget(target.group_id, { members: target.open === "members" });
    }
  }

  async function openLandingTarget(landing: {
    kind: "board" | "group";
    id: string;
  }): Promise<void> {
    if (landing.kind === "board") {
      await openBoardTarget(landing.id, { quiet: true });
    } else {
      await openGroupTarget(landing.id, { quiet: true });
    }
  }
  // The shell's route carries the unified Plugins page.
  const librarySection = (): "plugins" | null => (view() === "plugins" ? "plugins" : null);

  // The device page replaces the workspace until the User decides, so the
  // terminal's link lands on one screen instead of the whole client. It is a
  // component because a Show's fallback is built as soon as its props are read,
  // and nothing on this route may run while the workspace is the one on screen.
  // The code is read once: the page keeps the one it was opened with, and a
  // later history change is a different visit.
  // A device sign-in that leaves for an identity provider comes back through
  // the provider's redirect, which carries `return_to` but not the code, so the
  // approval page writes the code into that path whenever nothing else names it.
  function deviceLoginReturnTo(): string {
    const known = returnToFromLocation();
    if (known !== "") return known;
    const code = normalizeDeviceCode(pendingDeviceCode() ?? "");
    return code === "" ? "" : safeReturnTo(`/device?code=${encodeURIComponent(code)}`);
  }

  // The Chat page's ports: the shell owns the account, the workspace lifecycle,
  // the route's viewport and overview, and the surfaces another page composes.
  // The page turns these deps into its own surface when it mounts.
  const providerBusy = () => chatRuntime.providerWriting() || shellState.busy;
  const chatPageDeps: ChatPageDeps = {
    runtime: chatRuntime,
    chat: chatState,
    setChat: setChatState,
    commands,
    inFlightMode: () => settingsState.inFlightMode,
    vaultEntries: () => settingsState.vault,
    boards: () => [...boards.active(), ...boards.archived()],
    taskEvents: route.taskEvents,
    threadRequest: route.threadRequest,
    providerBusy,
    saveChatBotModel,
    previewCatalog,
    previewProvider,
    testProvider: testProviderDraft,
  };
  // A new Bot opens where the reader asked for it; a Board Task opens the
  // Board and then its Task.
  function openCreatedBot(bot: Bot, destination: "chat" | "settings") {
    if (destination === "settings") void openBotDetails(bot);
    else void openBotChat(bot);
  }
  function openBoardTaskFromChat(board: string, task: string) {
    openBoard(board);
    openBoardTask(task);
  }

  function openBoardRequest(
    boardId: string,
    request?: string | null,
    options: { replace?: boolean } = {},
  ) {
    openBoard(boardId, {
      replace: options.replace,
      focus: { tab: "tasks", requests: true, requestId: request ?? null },
    });
  }

  const boardInbox = createHistoryDialog({
    isMobile,
    key: "BoardInbox",
    onClose: () => {
      void digestAck();
    },
  });

  const chatShellPorts = (account: ChatShellPorts["session"]["account"]): ChatShellPorts => {
    const surfaces = createChatSurfaces({
      account,
      vendors,
      providerBusy,
      error: errorText,
      readFailed: () => shellState.readFailed,
      shellBusy: () => shellState.busy,
      retryWorkspace: () => void retryWorkspace(),
      connectVendor,
      connectProvider,
      previewCatalog,
      previewProvider,
      testProvider: testProviderDraft,
      paneWidths,
    });
    return {
      soloLocal,
      publicPagesEnabled,
      session: { account },
      workspace: {
        state: () => shellState.workspace,
        readFailed: () => shellState.readFailed,
        error: errorText,
        retry: () => void retryWorkspace(),
        models: () => shellState.models,
        providers: () => shellState.providers,
      },
      frame: { chatView, showChat, chatSurface, needsSetup },
      viewport: { isMobile: route.isMobile, isWide: route.isWide },
      pane: {
        layout: paneWidths.layout,
        setPanelVisible: paneWidths.setPanelVisible,
        setRosterCollapsed: paneWidths.setRosterCollapsed,
      },
      overview: {
        open: () => view() === "bot-overview",
        onOpen: route.openBotOverview,
        onClose: route.closeBotOverview,
      },
      surfaces,
      navigate: {
        openBotPanel,
        onCreatedBot: openCreatedBot,
        onCreateBoard: () => setNewBoardOpen(true),
        onOpenBoardTask: openBoardTaskFromChat,
        onOpenRun: runDetails.open,
        onOpenPlugins: () => openPluginsTab("added"),
        onOpenModelsSettings: openModelsSettings,
        onOpenApprovalsSettings: openApprovalsSettings,
        onOpenAttentionSheet: () => boardInbox.show(),
        peopleEvents,
        onOpenAction: openActionTarget,
        groupMembersRequest,
        clearGroupMembersRequest,
      },
    };
  };

  // The signed-in Chat surface: the shell object is built once per account, so
  // the composed surfaces (Setup, the workspace failure) mount once.
  function ChatSurface(props: {
    deps: ChatPageDeps;
    account: ChatShellPorts["session"]["account"];
  }) {
    const shell = chatShellPorts(props.account);
    return <ChatPage deps={props.deps} shell={shell} />;
  }

  // The Space client's signed-in frame. A deployment root renders the Host
  // pages instead, so one build serves both origins; the dispatch below keeps
  // the two trees apart.
  //
  // What the Chat on screen is doing, from the merged projection of its Runs.
  // Every mark the Chat shows, and its composer, read this one word: a Run the
  // page does not follow still shows in the Chat.
  function SpaceClient() {
    return (
      <Show
        when={outdated()}
        fallback={
          <Show when={ready()} fallback={<Boot />}>
            <Show
              when={!offline()}
              fallback={
                <Offline
                  onRetry={() => void boot()}
                  local={lastKnownDeploymentMode() === "local"}
                />
              }
            >
              <Show
                when={pendingDeviceCode() === undefined && connectPair() === undefined}
                fallback={
                  connectPair() === undefined ? (
                    <DeviceRoute
                      account={shellState.account}
                      config={deployment()}
                      deviceCode={untrack(() => pendingDeviceCode() ?? null)}
                      returnTo={deviceLoginReturnTo()}
                      onAuthed={afterAuthed}
                      onLeave={leaveDevice}
                      onOpenSessions={() => void openDeviceSessions()}
                    />
                  ) : (
                    <ConnectRoute
                      config={untrack(() => deployment())}
                      pair={untrack(() => connectPair() ?? null)}
                      onAuthed={afterConnect}
                      initiallyOffline={
                        untrack(() => deployment()) === null &&
                        lastKnownDeploymentMode() === "local"
                      }
                      onRetryConfig={() => void boot()}
                    />
                  )
                }
              >
                <Show
                  when={shellState.account}
                  fallback={
                    <SignedOutRoutes
                      mode={authMode()}
                      config={deployment()}
                      token={authSecret()}
                      returnTo={returnToFromLocation()}
                      invitationToken={
                        new URLSearchParams(location.search).get("join") === "1"
                          ? authSecret()
                          : undefined
                      }
                      onAuthed={afterAuthed}
                    />
                  }
                >
                  {(account) => (
                    <>
                      <div
                        class={`${shellClass()}${
                          view() === "board" && boardTask() !== null && !isMobile()
                            ? " app--board-docked"
                            : ""
                        }`}
                        style={paneWidths.style()}
                      >
                        <Roster
                          account={account()}
                          soloLocal={soloLocal()}
                          lockedOutIfSignedOut={lockedOutIfSignedOut()}
                          homeBanner={homeBanner()}
                          bots={chatState.bots}
                          users={chatState.users}
                          chats={chatState.chats}
                          groups={chatState.groups}
                          workspaceFailed={shellState.workspace === "failed"}
                          readFailed={shellState.readFailed}
                          onRetryWorkspace={() => void retryWorkspace()}
                          activeChat={chatState.activeChat}
                          activeGroup={chatState.activeGroup}
                          previews={chatState.previews}
                          statuses={chatStates()}
                          progress={chatProgress()}
                          groupStatuses={groupStates()}
                          groupProgress={groupProgress()}
                          groupWaitingOn={groupWaitingOn}
                          unread={chatState.unread}
                          attention={attentionEntries()}
                          attentionOutcomeCount={chatState.recentOutcomes.length}
                          onOpenAttention={() => boardInbox.show()}
                          libraryOpen={libraryView()}
                          boards={boards.active()}
                          archivedBoards={boards.archived()}
                          boardSummaries={boardSummaries()}
                          activeBoardId={view() === "board" ? board() : null}
                          boardsOpen={view() === "boards"}
                          onCreateBoard={() => setNewBoardOpen(true)}
                          allTasksOpen={view() === "all-tasks"}
                          automationsOpen={view() === "automations"}
                          computers={chatState.computers}
                          models={shellState.workspace === "ready" ? shellState.models : undefined}
                          providers={shellState.providers}
                          canCreateBot={canCreateBot()}
                          mobile={isMobile()}
                          collapsed={paneWidths.layout().rosterCollapsed}
                          onExpand={() => paneWidths.setRosterCollapsed(false)}
                          onCreateBot={(name, computer, picture, instructions, description) =>
                            createBot(name, computer, picture, instructions, description)
                          }
                          onPrimaryBot={(bot) => setPrimaryBot(bot)}
                          onDetails={(bot) => void openBotDetails(bot)}
                          onDelete={requestDelete}
                          onChat={(chat, waiting) => {
                            setView("chats");
                            // Choosing a Chat is a step of its own: the phone's history gets
                            // an entry, so its system Back closes the Chat the way the
                            // page's own Back does.
                            remember({
                              chat: chat.id,
                              view: "chats",
                              settings: false,
                              search: false,
                              section: null,
                              bot: null,
                            });
                            // Land on the same pending card the roster row names.
                            void selectChat(
                              chat,
                              waiting && waiting.kind !== "takeover" ? attentionId(waiting) : null,
                            );
                          }}
                          onGroup={(group, waiting) => {
                            setView("chats");
                            remember({
                              chat: group.id,
                              view: "chats",
                              settings: false,
                              search: false,
                              section: null,
                              bot: null,
                            });
                            void selectGroup(
                              group,
                              waiting && waiting.kind !== "takeover" ? attentionId(waiting) : null,
                            );
                          }}
                          onCreateGroup={(name, users, bots, isPublic, description) =>
                            createGroup(name, users, bots, isPublic, description)
                          }
                          onGroupSettings={(group) => setGroupSettings(group)}
                          onStart={(bot) => void openBotChat(bot)}
                          onNameBot={() => void refreshComputers()}
                          onSearch={() => openSearch()}
                          searchOpen={searchOpen()}
                          newBotRequest={newBotRequest()}
                          onPlugins={() => selectView("plugins")}
                          onBoards={() => selectView("boards")}
                          onBoard={(known) => openBoard(known.board)}
                          onBoardRequests={(known) => {
                            if (known) openBoardRequest(known.board);
                            else boardInbox.show();
                          }}
                          onAllTasks={() => selectView("all-tasks")}
                          onAutomations={() => selectView("automations")}
                          onSettings={() => openSettings()}
                          onSpaceSettings={() => {
                            openSettings();
                            chooseSettingsSection("general");
                          }}
                          hostedSpace={hostedSpace()}
                          consoleLinks={consoleLinks()}
                          onSignOut={() => signOut()}
                          notificationMuted={notificationMuted}
                          notificationBusy={notificationBusy}
                          onNotificationMute={setNotificationMuted}
                        />
                        <Show when={boardInbox.open()}>
                          <BoardRequestsSheet
                            entries={attentionEntries()}
                            outcomes={chatState.recentOutcomes}
                            boards={boards.active()}
                            groups={chatState.groups}
                            users={chatState.users}
                            bots={chatState.bots}
                            computers={chatState.computers}
                            account={account()}
                            commands={commands}
                            vaultEntries={settingsState.vault}
                            onOpenApprovalsSettings={openApprovalsSettings}
                            onOpen={(id, request) => {
                              boardInbox.dismiss();
                              openBoardRequest(id, request, { replace: true });
                            }}
                            onOpenConversation={(entry) => {
                              boardInbox.dismiss();
                              const conversation = entry.conversation;
                              if (conversation === null) return;
                              setView("chats");
                              remember({
                                chat: conversation.id,
                                view: "chats",
                                settings: false,
                                search: false,
                                section: null,
                                bot: null,
                              });
                              const waiting = entry.kind !== "takeover" ? attentionId(entry) : null;
                              if ("members" in conversation) {
                                void selectGroup(conversation, waiting);
                              } else {
                                void selectChat(conversation, waiting);
                              }
                            }}
                            onOpenOutcome={(outcome) => {
                              boardInbox.dismiss();
                              void openTaskTarget(outcome.board, outcome.task, outcome.thread, {
                                replace: true,
                              });
                            }}
                            onChanged={() => refreshAttention()}
                            onMarkSeen={() => void digestAck()}
                            onTakeover={async (bot, run, request, decision) => {
                              await openTakeover(bot, run, request, decision);
                              // The Chat replaced the phone's sheet entry, so
                              // hiding the sheet leaves no Back marker behind.
                              boardInbox.dismiss();
                            }}
                            onClose={() => {
                              boardInbox.close();
                            }}
                          />
                        </Show>
                        <Show when={!isMobile() && !libraryView()}>
                          <PaneResizer
                            side="roster"
                            layout={paneWidths}
                            controls="bot-roster"
                            label={t("pane.roster")}
                            hint={t("pane.hint")}
                            valueText={(width, collapsed) =>
                              collapsed
                                ? t("pane.roster.folded", { width })
                                : t("pane.width", { width })
                            }
                          />
                        </Show>
                        <FaultBoundary onClose={closeMainSurface}>
                          <main
                            class={`main${
                              paneWidths.layout().panelPlacement === "overlay"
                                ? " main--detail-overlay"
                                : paneWidths.layout().panelPlacement === "dock"
                                  ? " main--detail-dock"
                                  : paneWidths.layout().panelPlacement === "full"
                                    ? " main--detail-full"
                                    : ""
                            }`}
                            inert={libraryView()}
                          >
                            <BoardsPage
                              section={boardSection}
                              soloLocal={soloLocal}
                              publicPagesEnabled={publicPagesEnabled}
                              boardId={board}
                              boardTask={boardTask()}
                              onOpenBoardTask={(task, replace) => openBoardTask(task, { replace })}
                              onCloseBoardTask={closeBoardTask}
                              focus={boardFocus()}
                              account={account}
                              commands={commands}
                              boards={boards.active}
                              archivedBoards={boards.archived}
                              boardsStatus={boards.status}
                              boardsError={boards.error}
                              refreshBoards={boards.refresh}
                              groups={() => chatState.groups}
                              bots={() => chatState.bots}
                              users={() => chatState.users}
                              computers={() => chatState.computers}
                              credentials={() => Object.values(chatState.requests)}
                              attention={() => attentionEntries()}
                              approvalDecisions={() => chatState.approvalDecisions}
                              vaultEntries={() => settingsState.vault}
                              onVaultChanged={refreshVault}
                              onOpenBotChat={(bot) => {
                                const known = chatState.bots.find((row) => row.id === bot);
                                if (known) void openBotChat(known);
                              }}
                              onOpenApprovalsSettings={openApprovalsSettings}
                              events={() => boardEvents() + boardContentEvents() + taskEvents()}
                              openings={boardOpenings}
                              pageEvents={pageEvents}
                              notificationMuted={notificationMuted}
                              notificationBusy={notificationBusy}
                              onNotificationMute={setNotificationMuted}
                              onNavigate={selectView}
                              onOpenBoard={(known) => openBoard(known)}
                              onCloseBoard={closeBoard}
                              onOpenTask={(task) => void openTask(task)}
                              peopleEvents={peopleEvents}
                              onOpenAction={openActionTarget}
                              onClearBoardFocus={clearBoardFocus}
                            />
                            <AutomationsPage
                              open={view() === "automations"}
                              commands={commands}
                              bots={chatState.bots}
                              onOpenBot={(bot) => void openBotDetails(bot, "standing")}
                              onBack={() => selectView("chats")}
                            />
                            <Show when={showManage()}>
                              <BotPanel
                                initialTab={botEntry()}
                                soloLocal={soloLocal()}
                                mobile={isMobile()}
                                account={account()}
                                boards={[...boards.active(), ...boards.archived()]}
                                commands={commands}
                                vaultEvents={vaultEvents()}
                                bot={chatState.pageBot}
                                computer={chatState.pageComputer}
                                computers={chatState.computers}
                                models={shellState.models}
                                providers={shellState.providers}
                                vendors={vendors()}
                                rules={chatState.rules}
                                memories={chatState.memories}
                                users={chatState.pageUsers}
                                skills={chatState.pageSkills}
                                mcps={chatState.pageMcps}
                                status={
                                  chatState.activeChat?.bot === chatState.pageBot?.id
                                    ? chatStatus()
                                    : "idle"
                                }
                                activity={
                                  chatState.activeChat?.bot === chatState.pageBot?.id
                                    ? (activity() ?? null)
                                    : null
                                }
                                busy={settingsState.managing}
                                error={manageErrorText()}
                                onClose={closeBotPanel}
                                onRename={(name) => renameBot(name)}
                                onDescription={saveBotDescription}
                                onInstructions={saveBotInstructions}
                                onPicture={saveBotPicture}
                                onAccess={(access) => updateBotAccess(access)}
                                onPrimaryBot={(bot) => setPrimaryBot(bot)}
                                onResponseMode={(mode) => setResponseMode(mode)}
                                onManagePlugins={() => openPluginsTab("added")}
                                onOpenChannels={() => {
                                  openSettings();
                                  chooseSettingsSection("channels");
                                }}
                                settingsOpen={settingsOpen()}
                                onRequestDelete={() => {
                                  const bot = chatState.pageBot;
                                  if (bot) requestDelete(bot);
                                }}
                                onModel={(model, thinking) => saveBotModel(model, thinking)}
                                onGrantAdd={(path) => grantFolder(path)}
                                onGrantRemove={(path) => dropGrant(path)}
                                onReadGrantAdd={(path) => grantReadFolder(path)}
                                onReadGrantRemove={(path) => dropReadGrant(path)}
                                onOpenApprovals={openApprovalsSettings}
                                onFullAccess={(on) => setFullAccess(on)}
                                onMove={(computer) => moveBotTo(computer)}
                                onReset={() => resetWorkspace()}
                                onRuleAdd={(rule) => addRule(rule)}
                                onRulesRemove={(rules) => removeRules(rules)}
                                onMemorySave={(write) => saveMemory(write)}
                                onMemoryRemove={(memory) => removeMemory(memory)}
                                standing={chatState.standing}
                                onStandingLoad={() => {
                                  const botId = untrack(() => chatState.pageBot?.id);
                                  if (botId) void chatRuntime.loadStandingWork(botId);
                                }}
                                onStandingHistory={(work) =>
                                  void chatRuntime.loadStandingHistory(work)
                                }
                                onStandingPause={(work, paused) =>
                                  void chatRuntime.setStandingPaused(work, paused)
                                }
                                onStandingRun={(work) => void chatRuntime.runStandingWork(work)}
                                onStandingRemove={chatRuntime.removeStandingWork}
                                onStandingEdit={(work, field) =>
                                  void chatRuntime.editStandingWork(work, field)
                                }
                                notificationMuted={notificationMuted}
                                notificationBusy={notificationBusy}
                                onNotificationMute={setNotificationMuted}
                                groupIds={chatState.groups.map((group) => group.id)}
                                inGroup={
                                  chatState.pageBot !== null &&
                                  chatState.groups.some((group) =>
                                    group.members.some(
                                      (entry) =>
                                        entry.member.kind === "bot" &&
                                        entry.member.id === chatState.pageBot?.id,
                                    ),
                                  )
                                }
                                onOpenRun={runDetails.open}
                              />
                            </Show>
                            <ChatSurface deps={chatPageDeps} account={account} />
                            {/* A Page whose own Chat, Group, and Board are gone opens
                                over the main area in the shell's viewer, as a reader
                                does. */}
                            <Show when={strayPage()}>
                              {(page) => (
                                <PageViewer
                                  page={page()}
                                  commands={commands}
                                  account={account()}
                                  users={chatState.users}
                                  boards={allBoards()}
                                  soloLocal={soloLocal()}
                                  publicPagesEnabled={publicPagesEnabled()}
                                  pageEvents={pageEvents()}
                                  onClose={() => setStrayPage(null)}
                                />
                              )}
                            </Show>
                            <Show when={runDetails.run()} keyed>
                              {(run) => (
                                <RunDetailsView
                                  run={run}
                                  focusAction={runDetails.focusAction()}
                                  commands={commands}
                                  computers={chatState.computers}
                                  onClose={runDetails.close}
                                  onOpenRun={runDetails.open}
                                  onOpenSettingsModels={openModelsSettings}
                                />
                              )}
                            </Show>
                          </main>
                          <LibraryPage
                            commands={commands}
                            section={librarySection}
                            tab={pluginsTab}
                            setTab={selectPluginsTab}
                            mobile={isMobile()}
                            account={account}
                            isAdmin={isAdmin}
                            bots={() => chatState.bots}
                            members={memberCount()}
                            soloLocal={soloLocal()}
                            setBots={(listed) => updateChat({ bots: listed })}
                            events={libraryEvents}
                            openings={libraryOpenings}
                            onNavigate={selectView}
                          />
                          <SearchPage
                            commands={commands}
                            account={account}
                            bots={() => chatState.bots}
                            groups={() => chatState.groups}
                            boards={allBoards}
                            users={() => chatState.users}
                            open={searchOpen}
                            onOpen={(kind, result) => openSearchResult(kind, result)}
                            onClose={() => closeSearch()}
                          />
                          <SettingsPage
                            commands={commands}
                            state={settingsState}
                            setState={setSettingsState}
                            account={account}
                            setAccount={(next) => updateShell({ account: next })}
                            chat={{
                              computers: chatState.computers,
                              bots: chatState.bots,
                              users: chatState.users,
                            }}
                            shell={{ providers: shellState.providers, models: shellState.models }}
                            setComputers={(list) => updateChat({ computers: list })}
                            setProvidersModels={(providers, models) =>
                              updateShell({ providers, models })
                            }
                            readComputers={readComputers}
                            refreshVault={refreshVault}
                            peopleEvents={peopleEvents}
                            providerEvents={providerEvents}
                            computerEvents={computerEvents}
                            ruleEvents={ruleEvents}
                            open={settingsOpen}
                            section={settingsSection}
                            mobile={isMobile}
                            onSection={(next) => chooseSettingsSection(next)}
                            onClose={closeSettings}
                            sectionHead={() => vaultHead()}
                            vaultPanel={() => (
                              <VaultPage
                                mcpEvents={libraryEvents}
                                commands={commands}
                                bots={() => chatState.bots}
                                computers={() => chatState.computers}
                                entries={() => settingsState.vault}
                                status={() => settingsState.vaultStatus}
                                onRefresh={refreshVault}
                                onOpenPlugins={manageMcpCredentials}
                                onHead={setVaultHead}
                                soloLocal={soloLocal()}
                              />
                            )}
                            onOpenDesktop={(bot) => void openDesktop(bot)}
                            onSessionExpired={leaveSession}
                            onLeaveSpace={completeSpaceLeave}
                            onEnterDeviceCode={openDeviceEntry}
                            autoOpenPhoneConnect={phoneConnectAutoOpen}
                            signOut={signOut}
                            signOutEverywhere={signOutEverywhere}
                            spaceMuted={notificationMuted({ kind: "space" })}
                            onSpaceMuted={(muted) => setNotificationMuted({ kind: "space" }, muted)}
                            loadMutes={loadMutes}
                            readInFlightMode={readInFlightMode}
                            writeInFlightMode={writeInFlightMode}
                            readApprovalMode={readApprovalMode}
                            writeApprovalMode={writeApprovalMode}
                            writeReviewModel={writeReviewModel}
                            onSpaceRenamed={handleSpaceRenamed}
                            soloLocal={soloLocal()}
                            memberCount={memberCount()}
                            hostIdentity={hostIdentity()}
                            onHostIdentityChange={(identity) => {
                              // A credential change is the newest word on the
                              // Account: invalidate any read still in flight so
                              // a slow cold-start answer cannot overwrite it.
                              // The lockout state never clears to an unknown
                              // identity; signing out is the one reset.
                              if (identity === null) return;
                              hostIdentityRead += 1;
                              setHostIdentity(identity);
                            }}
                            lockedOutIfSignedOut={lockedOutIfSignedOut()}
                          />
                        </FaultBoundary>
                      </div>
                      <Show when={newBoardOpen()}>
                        <BoardFormSheet
                          account={account()}
                          soloLocal={soloLocal()}
                          bots={chatState.bots}
                          users={chatState.users}
                          computers={chatState.computers}
                          commands={commands}
                          onClose={() => setNewBoardOpen(false)}
                          onCreated={(createdBoard) => {
                            setNewBoardOpen(false);
                            void boards.refresh().then(() => openBoard(createdBoard));
                          }}
                        />
                      </Show>
                      <Show keyed when={groupSettings()}>
                        {(group) => (
                          <GroupSettingsSheet
                            group={group}
                            onSave={(name, description) =>
                              updateGroupDetails(group.id, name, description)
                            }
                            onSaved={() => setGroupSettings(null)}
                            onClose={() => setGroupSettings(null)}
                          />
                        )}
                      </Show>
                      {/* The dialog reads the Bot it was opened with, never the
                      signal that closes it: a keyed Show hands it the value,
                      so clearing the signal swaps the dialog out instead of
                      re-running its effects with a null Bot. */}
                      <Show keyed when={pendingDeleteBot()}>
                        {(bot) => (
                          <DeleteBotDialog
                            bot={bot}
                            status={chatStates()[bot.chat] ?? "idle"}
                            computerName={deleteComputerName(bot)}
                            nextPrimary={nextPrimaryAfter(bot)}
                            onConfirm={() => deleteBot(bot.id)}
                            onClose={() => setPendingDeleteBot(null)}
                          />
                        )}
                      </Show>
                      <ReconnectNotice commands={commands} />
                    </>
                  )}
                </Show>
              </Show>
            </Show>
          </Show>
        }
      >
        <PageExpired />
      </Show>
    );
  }

  return (
    <Show when={hostFallback()} fallback={<SpaceClient />}>
      <Loading fallback={<Boot />}>
        <ConsoleApp />
      </Loading>
    </Show>
  );
}
