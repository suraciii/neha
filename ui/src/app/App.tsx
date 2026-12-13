import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createSignal,
  createStore,
  Errored,
  Loading,
  lazy,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { createChatShell } from "@/app/chat/shell";
import { createRecordFeed } from "@/app/model/record";
import { createRoute } from "@/app/model/route";
import { createRunDetailsOverlay } from "@/app/model/runDetailsOverlay";
import { createSession } from "@/app/model/session";
import { emptyShellState, type ShellState } from "@/app/model/store";
import Boot from "@/app/shell/Boot";
import ConnectHintBanner from "@/app/shell/ConnectHintBanner";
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
  type ChatState,
  createChatRuntime,
  DeleteBotDialog,
  emptyChatState,
  RunDetailsView,
  WorkspaceFailure,
} from "@/pages/chat";
import { LibraryPage } from "@/pages/library";
import { SearchPage } from "@/pages/search";
import {
  emptySettingsState,
  mergeEntries,
  SettingsPage,
  type SettingsState,
} from "@/pages/settings";
import { SetupPage } from "@/pages/setup";
import { type VaultHead, VaultPage } from "@/pages/vault";
import {
  ApiError,
  type ApprovalMode,
  adminConsoleUrl,
  api,
  type Bot,
  type CatalogPreview,
  Commands,
  type Computer,
  computerOffersScreen,
  type DeploymentConfig,
  deploymentFromSpaceBootstrap,
  deploymentFromSpaceSettings,
  type InFlightMode,
  isLocalDeployment,
  type ProviderPreviewResult,
  type ProviderProtocol,
  type ProviderTestResult,
  type SpaceBootstrap,
  type TaskView,
  type ThinkingLevel,
} from "@/shared/api";
import {
  ConnectView,
  fragmentToken,
  LoginView,
  normalizeDeviceCode,
  oauthErrorCode,
  ResetView,
  returnToFromLocation,
  SetupView,
  SpaceInviteView,
  safeReturnTo,
} from "@/shared/authentication";
import { spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computerIdentity";
import { lastKnownDeploymentMode, rememberDeploymentMode } from "@/shared/lib/deploymentMode";
import { messageFor } from "@/shared/lib/errors";
import { browserLocation } from "@/shared/lib/navigation";
import {
  browserConnectHintApplies,
  dismissBrowserConnectHint,
  takeBrowserConnectHint,
} from "@/shared/lib/pwa";
import { runDetailsEnabled } from "@/shared/lib/runDetails";
import { TerminalApprovalPage } from "@/shared/terminal";

const HostApp = lazy(() => import("@/pages/hosting"));

// A failed surface must not take the shell with it: the roster and the rest of
// the client stay mounted while the main area offers Retry and Close. Retry
// clears the caught error, and Close returns to the neutral main area the page
// already shows, where the User can open another surface.
function FaultBoundary(props: { onClose: () => void; children: JSX.Element }) {
  return (
    <Errored
      fallback={(_error, reset) => (
        <div class="select-chat" role="alert">
          <p class="select-chat__text">{t("fault.text")}</p>
          <div class="select-chat__actions">
            <button class="btn btn--primary" type="button" onClick={reset}>
              {t("fault.retry")}
            </button>
            <button
              class="btn btn--quiet"
              type="button"
              onClick={() => {
                // Clear the failed surface first: resetting the boundary rerenders
                // its children, and a surface still selected would throw again.
                props.onClose();
                reset();
              }}
            >
              {t("fault.close")}
            </button>
          </div>
        </div>
      )}
    >
      {props.children}
    </Errored>
  );
}

export default function App() {
  const [chatState, setChatState] = createStore<ChatState>(emptyChatState());
  const [settingsState, setSettingsState] = createStore<SettingsState>(emptySettingsState());
  const [shellState, setShellState] = createStore<ShellState>(emptyShellState());
  // Moves whenever the recorded sending preference changes, so a read that
  // started before the change cannot put its older answer back.
  let inFlightModeVersion = 0;
  // The same guard for the recorded approval mode.
  let approvalModeVersion = 0;
  // Writes one slice's fields. Solid 2's store setter takes an updater, so a
  // patch is assigned into the draft; the page slice owns the shape.
  function updateChat(patch: Partial<ChatState>) {
    setChatState((draft) => {
      Object.assign(draft, patch);
    });
  }
  function updateSettings(patch: Partial<SettingsState>) {
    if (patch.inFlightMode !== undefined) inFlightModeVersion += 1;
    if (patch.approvalMode !== undefined) approvalModeVersion += 1;
    setSettingsState((draft) => {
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
      updateChat({ computers });
      updateSettings({ computersStatus: "ready" });
      return computers;
    } catch (reason) {
      if (generation !== computersGeneration) return null;
      updateSettings({ computersStatus: "error" });
      throw reason;
    }
  }

  // One arbiter for every read and write of the signed-in User's sending
  // preference. A command's answer is applied only when no newer change (a
  // streamed event, another command, or a local save) landed while it ran.
  function beginInFlightMode(): { version: number; before: InFlightMode } {
    return {
      version: ++inFlightModeVersion,
      before: untrack(() => settingsState.inFlightMode),
    };
  }
  function settleInFlightMode(
    token: { version: number; before: InFlightMode },
    mode: InFlightMode,
  ) {
    if (
      token.version !== inFlightModeVersion ||
      untrack(() => settingsState.inFlightMode) !== token.before
    ) {
      return;
    }
    updateSettings({ inFlightMode: mode });
  }
  // The startup read and the Sending section share this reader, so a delayed
  // answer from either cannot restore a preference a streamed change replaced.
  async function readInFlightMode(): Promise<void> {
    const token = beginInFlightMode();
    const answer = await commands.command("preference_list");
    settleInFlightMode(token, answer.in_flight_mode);
  }
  // A write's answer is arbitrated the same way: a change recorded elsewhere
  // after the write was sent is newer than the write's own snapshot.
  async function writeInFlightMode(mode: InFlightMode): Promise<void> {
    const token = beginInFlightMode();
    const answer = await commands.command("preference_set", {
      in_flight_mode: mode,
    });
    settleInFlightMode(token, answer.in_flight_mode);
  }
  function beginApprovalMode(): { version: number; before: ApprovalMode } {
    return {
      version: ++approvalModeVersion,
      before: untrack(() => settingsState.approvalMode),
    };
  }
  function settleApprovalMode(
    token: { version: number; before: ApprovalMode },
    mode: ApprovalMode,
    autoReviewAvailable: boolean | null,
  ) {
    if (
      token.version !== approvalModeVersion ||
      untrack(() => settingsState.approvalMode) !== token.before
    ) {
      return;
    }
    updateSettings({ approvalMode: mode, autoReviewAvailable });
  }
  // Settings reads the whole preference pair; each half settles under its own
  // version so one preference's change cannot restore the other's older value.
  async function readApprovalMode(): Promise<void> {
    const token = beginApprovalMode();
    const answer = await commands.command("preference_list");
    settleApprovalMode(
      token,
      answer.approval_mode ?? "standard",
      answer.auto_review_available ?? null,
    );
  }
  async function writeApprovalMode(mode: ApprovalMode): Promise<void> {
    const token = beginApprovalMode();
    const answer = await commands.command("preference_approval_mode_set", { approval_mode: mode });
    settleApprovalMode(
      token,
      answer.approval_mode ?? mode,
      untrack(() => settingsState.autoReviewAvailable),
    );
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
        yourSpacesUrl: `${config.root_origin.replace(/\/$/, "")}/your-spaces`,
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

  const isOperator = () =>
    !isLocalDeployment(deployment()) &&
    (shellState.account?.is_operator === true ||
      deployment()?.account?.is_operator === true ||
      settingsState.members.some(
        (member) => member.local_user_id === shellState.account?.id && member.is_operator,
      ));
  const adminUrl = () => adminConsoleUrl(deployment(), isOperator());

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
  // The shell's "Connect phone…" request: either the Local Space URL's
  // `#connect-phone` fragment or the menu event on an already-open page. Both
  // open Settings at Account and ask that pane to open its Connect phone
  // dialog; a signed-out page ignores the request.
  const [phoneConnectRequested, setPhoneConnectRequested] = createSignal(false);
  const [phoneConnectAutoOpen, setPhoneConnectAutoOpen] = createSignal(false);
  // A Provider link finishes on the Account page. A SingleOrigin Space keeps
  // Account security in Settings, so the entry holds the callback's values
  // until the workspace knows who is signed in, then opens that pane.
  const [accountCallbackRequested, setAccountCallbackRequested] = createSignal(false);
  const [pendingDeleteBot, setPendingDeleteBot] = createSignal<Bot | null>(null);
  // The Hosted Space this browser serves: the directory's name and the
  // deployment root it belongs to. The roster names it and the window title
  // follows it; a Local Space leaves this null and keeps the roster quiet.
  const [hostedSpace, setHostedSpace] = createSignal<{
    name: string | null;
    yourSpacesUrl: string;
  } | null>(null);
  // What the deployment says about itself: whether this origin is the root or
  // one Space's subdomain, and which entry the address bar asks for.
  const [deployment, setDeployment] = createSignal<DeploymentConfig | null>(null);
  // The root fallback loads the Host pages lazily on demand, keeping them out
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

  // The callback values a Provider link can return with. A `/account` path that
  // carries one of them asks for the Account pane, not for the workspace.
  const atAccountRoute = () => location.pathname.replace(/\/+$/, "") === "/account";

  function accountCallbackQuery(): string {
    if (!atAccountRoute()) return "";
    const params = new URLSearchParams(location.search);
    const answered = ["oauth_pending", "oauth_error"].some((name) => params.has(name));
    return answered ? location.search : "";
  }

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

  // The route first: it owns the signals and history the chat runtime reads,
  // and the chat it asks for is the runtime created just below.
  const route = createRoute({
    chat: () => chatRuntime,
    chatState,
    shell: shellState,
    hostedSpaceName: () =>
      hostedSpace()?.name ??
      (!isLocalDeployment(deployment()) ? (deployment()?.space_name ?? null) : null),
    ready: () => session?.ready() ?? false,
  });
  const {
    isMobile,
    isWide,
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
    boardFocus,
    openBoard,
    openBoardTask,
    closeBoard,
    closeBoardTask,
    threadRequest,
    openGroupThread,
    peopleEvents,
    providerEvents,
    computerEvents,
    selectView,
    openPluginsTab,
    selectPluginsTab,
    isAdmin,
    restoreScreen,
    remember,
    screen,
    screenOf,
    openSettings,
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
  const allBoards = () => [...boards.active(), ...boards.archived()];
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
  createEffect(
    () => !runDetailsEnabled() && runDetails.run() !== null,
    (shouldClose) => {
      if (shouldClose) runDetails.close();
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
    // Only a Board this page knows, or the Board it has open, owns the Board
    // content stream. A conversation the page has not read yet could be an
    // ordinary Chat or Group arriving before the workspace lists; those events
    // keep their normal preview, unread, File, and live Card handling.
    isBoardConversation: (conversation) =>
      board() === conversation || allBoards().some((known) => known.board === conversation),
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
    allowAllApprovals,
    attentionEntries,
    backToList,
    busyChat,
    canStop,
    cancelTakeover,
    clearTakeoverIntent,
    chatProgress,
    chatStates,
    chatStatus,
    changeGroupMember,
    changeGroupGrant,
    changeGroupSubscription,
    closeBotPage,
    closeChat,
    connectVendor,
    connectProvider,
    createBot,
    deleteBot,
    createGroup,
    deleteGroup,
    decideApproval,
    decideQuestion,
    decideTakeover,
    declineCredential,
    dispose,
    dropGrant,
    dropReadGrant,
    finishChatRetire,
    focus,
    focusMessage,
    grantFolder,
    grantReadFolder,
    groupProgress,
    groupStates,
    groupWaitingOn,
    handleRecordEvent,
    invalidateBotReads,
    leaveGroup,
    vendors,
    loadMutes,
    leavingChat,
    loadWorkspace,
    moveBotTo,
    notificationBusy,
    notificationMuted,
    setNotificationMuted,
    openBotChat,
    pageBotId,
    pageEvents,
    vaultEvents,
    fileEvents,
    panes,
    botsGeneration,
    refreshBots,
    refreshComputers,
    refreshVault,
    saveMemory,
    removeMemory,
    removeRule,
    renameBot,
    saveBotInstructions,
    saveBotPicture,
    updateBotAccess,
    resetSession,
    resetWorkspace,
    saveBotModel,
    saveCredential,
    grantCredential,
    setManageBots,
    setPrimaryBot,
    screenOpen,
    selectChat,
    selectPageBot,
    sendMessage,
    setFocus,
    setFocusMessage,
    setFullAccess,
    setPageBotId,
    setResponseMode,
    setScreenOpen,
    setTakeoverClaim,
    shownActivity,
    shownActivities,
    startFollowing,
    stopRun,
    selectGroup,
    stoppedActivity,
    takeoverClaim,
    takeoverIntent,
    waitingBots,
    waitingOf,
    waitingRunOf,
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
      onCleanup(stop);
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
    resetRoute: () => route.reset(),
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
  // the lazy HostApp.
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

      if (bootstrap !== null && bootstrap.address_mode === "subdomain") {
        const derived = deploymentFromSpaceBootstrap(bootstrap, location.origin);
        setDeployment(derived);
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
      rememberDeploymentMode(config.deployment_mode);
      const atDeploymentRoot = config.root_origin.replace(/\/$/, "") === location.origin;
      const normalizedPath = location.pathname.replace(/\/+$/, "");
      const atAdminRoute = normalizedPath === "/admin" || normalizedPath.startsWith("/admin/");
      if (
        atDeploymentRoot &&
        (config.ux_mode === "multi" ||
          (config.initialized && config.default_space_id === null) ||
          (config.ux_mode === "single" && !isLocalDeployment(config) && atAdminRoute))
      ) {
        setHostFallback(true);
        if (location.pathname === "/") history.replaceState(null, "", "/your-spaces");
        setReady(true);
        return;
      }
      setHostFallback(false);
      if (
        config.ux_mode === "single" &&
        (location.pathname === "/your-spaces" || atAdminRoute || atAccountRoute())
      ) {
        // A link's callback returns to the Account page with the value that
        // finishes it. The SingleOrigin entry renders Account security in
        // Settings, so the values come along and the pane reads them.
        const callback = accountCallbackQuery();
        if (callback !== "") setAccountCallbackRequested(true);
        history.replaceState(null, "", `/${callback}`);
      }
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

  // The one home-screen hint, above the roster list. It stays there on every
  // viewport: a wide window that auto-opens the Primary Bot has no empty home
  // surface left to hold it.
  function homeConnectBanner() {
    return (
      <Show when={homeConnectHint()}>
        <ConnectHintBanner
          onDismiss={() => {
            dismissBrowserConnectHint();
            setHomeConnectHint(false);
          }}
        />
      </Show>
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
        setHostedSpace(null);
        // The reader belongs to the Account that opened it; signing out or an
        // expired session drops it before another Account can see it.
        runDetails.reset();
        return;
      }
      void readHostedSpace();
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

  // A Provider link that finished at the IdP returns to the Account page. The
  // callback's one-time value waits there for a same-origin request, so the
  // entry opens Settings at Account, where the pane finishes the link and
  // clears the address bar.
  createEffect(
    () => [accountCallbackRequested(), ready(), offline(), shellState.account?.id ?? null] as const,
    ([requested, isReady, isOffline, account]) => {
      if (!requested || !isReady || isOffline) return;
      setAccountCallbackRequested(false);
      if (account === null) return;
      untrack(() => {
        openSettings();
        chooseSettingsSection("account");
      });
    },
  );

  // The title reads the waiting Bots, so it starts after the runtime exists.
  route.start();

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
    chatRuntime.dispose();
    void commands.close();
    window.removeEventListener("popstate", readDeviceRouteIntoState);
    window.removeEventListener("popstate", syncEntryRoute);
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

  async function openDeviceSessions(): Promise<void> {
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
      browserLocation.assign(`${deployment()?.root_origin.replace(/\/$/, "")}/account`);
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
    if (deployment()?.address_mode === "subdomain") {
      updateSettings({ managing: true, manageError: null });
      void api
        .logoutSpace()
        .then(() => {
          leaveSession();
          browserLocation.assign(`${deployment()?.root_origin.replace(/\/$/, "")}/your-spaces`);
        })
        .catch((reason: unknown) => {
          updateSettings({ managing: false, manageError: reason });
        });
      return;
    }
    updateSettings({ managing: true, manageError: null });
    void (async () => {
      try {
        await api.logout(false);
      } catch (reason) {
        if (!(reason instanceof ApiError) || reason.status !== 401) {
          updateSettings({ manageError: reason, managing: false });
          return;
        }
      }
      leaveSession();
    })();
  }

  // Leaving the Space ends this browser's membership. The root deployment
  // keeps the account, so the reader lands in Your Spaces; a Local Space has
  // no account left to keep and returns to its sign-in page.
  function completeSpaceLeave(outcome: "left" | "cleanup_pending"): void {
    const root = deployment()?.root_origin;
    if (root && deployment()?.address_mode === "subdomain") {
      const destination = new URL("/your-spaces", root);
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
  async function openTask(task: TaskView) {
    const group = chatState.groups.find((known) => known.id === task.group);
    if (!group) {
      // A standalone Board's Task opens in its Board first, then the Task's
      // Thread as a second phone step. Back returns to the Board's Tasks, not
      // all the way to the All Tasks list.
      openBoard(task.group);
      openBoardTask(task.task);
      return;
    }
    setView("chats");
    remember({
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    });
    await selectGroup(group);
    openGroupThread(group.id, task.thread);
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

  function DeviceRoute() {
    return (
      <Show
        when={shellState.account}
        fallback={
          <LoginView
            config={deployment()}
            deviceCode={untrack(() => pendingDeviceCode() ?? null)}
            returnTo={deviceLoginReturnTo()}
            onAuthed={afterAuthed}
          />
        }
      >
        {(account) => (
          <TerminalApprovalPage
            account={account()}
            code={untrack(() => pendingDeviceCode() ?? null)}
            standalone
            onLeave={leaveDevice}
            onOpenSessions={openDeviceSessions}
          />
        )}
      </Show>
    );
  }

  // The phone's connect entry. It owns the whole page before a session exists:
  // the pair nonce rides in on the query, and the one-time value is held only
  // in this component.
  function ConnectRoute() {
    // A Retry remounts this entry after reading the deployment again, so the
    // view reads its configuration once instead of tracking it.
    const config = untrack(() => deployment());
    return (
      <ConnectView
        config={config}
        pair={untrack(() => connectPair() ?? null)}
        onAuthed={afterConnect}
        initiallyOffline={config === null && lastKnownDeploymentMode() === "local"}
        onRetryConfig={() => void boot()}
      />
    );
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
                fallback={connectPair() === undefined ? <DeviceRoute /> : <ConnectRoute />}
              >
                <Show
                  when={shellState.account}
                  fallback={
                    <>
                      <Show when={authMode() === "setup"}>
                        <SetupView
                          config={deployment()}
                          token={authSecret()}
                          onAuthed={afterAuthed}
                        />
                      </Show>
                      <Show when={authMode() === "reset"}>
                        <ResetView config={deployment()} />
                      </Show>
                      <Show when={authMode() === "space-invite" || authMode() === "register"}>
                        <SpaceInviteView
                          config={deployment()}
                          token={authSecret()}
                          register={authMode() === "register"}
                        />
                      </Show>
                      <Show when={authMode() === "login"}>
                        <LoginView
                          config={deployment()}
                          returnTo={returnToFromLocation()}
                          invitationToken={
                            new URLSearchParams(location.search).get("join") === "1"
                              ? authSecret()
                              : undefined
                          }
                          onAuthed={afterAuthed}
                        />
                      </Show>
                    </>
                  }
                >
                  {(account) => (
                    <>
                      <div class={shellClass()} style={paneWidths.style()}>
                        <Roster
                          account={account()}
                          homeBanner={homeConnectBanner()}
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
                          onCreateBot={(name, computer, picture, instructions) =>
                            createBot(name, computer, picture, instructions)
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
                          onCreateGroup={(name, users, bots, isPublic) =>
                            createGroup(name, users, bots, isPublic)
                          }
                          onStart={(bot) => void openBotChat(bot)}
                          onNameBot={() => void refreshComputers()}
                          onSearch={() => openSearch()}
                          searchOpen={searchOpen()}
                          newBotRequest={newBotRequest()}
                          onPlugins={() => selectView("plugins")}
                          onBoards={() => selectView("boards")}
                          onBoard={(known) => openBoard(known.board)}
                          onAllTasks={() => selectView("all-tasks")}
                          onAutomations={() => selectView("automations")}
                          onSettings={() => openSettings()}
                          onSpaceSettings={() => {
                            openSettings();
                            chooseSettingsSection("general");
                          }}
                          hostedSpace={hostedSpace()}
                          adminUrl={adminUrl()}
                          onSignOut={() => signOut()}
                          notificationMuted={notificationMuted}
                          notificationBusy={notificationBusy}
                          onNotificationMute={setNotificationMuted}
                        />
                        <Show when={!isMobile() && !libraryView()}>
                          <PaneResizer
                            side="roster"
                            layout={paneWidths}
                            controls="bot-roster"
                            label={t("pane.roster")}
                            hint={t("pane.hint")}
                          />
                        </Show>
                        <FaultBoundary onClose={closeMainSurface}>
                          <main class="main" inert={libraryView()}>
                            <BoardsPage
                              section={boardSection}
                              boardId={board}
                              boardTask={boardTask()}
                              onOpenBoardTask={openBoardTask}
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
                              vaultEntries={() => settingsState.vault}
                              onVaultChanged={refreshVault}
                              onOpenBotChat={(bot) => {
                                const known = chatState.bots.find((row) => row.id === bot);
                                if (known) void openBotChat(known);
                              }}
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
                                onInstructions={saveBotInstructions}
                                onPicture={saveBotPicture}
                                onAccess={(access) => updateBotAccess(access)}
                                onPrimaryBot={(bot) => setPrimaryBot(bot)}
                                onManageBots={(on) => setManageBots(on)}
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
                                onFullAccess={(on) => setFullAccess(on)}
                                onMove={(computer) => moveBotTo(computer)}
                                onReset={() => resetWorkspace()}
                                onRuleAdd={(rule) => addRule(rule)}
                                onRuleRemove={(rule) => removeRule(rule)}
                                onMemorySave={(write) => saveMemory(write)}
                                onMemoryRemove={(memory) => removeMemory(memory)}
                                standing={chatState.standing}
                                onStandingLoad={() => {
                                  const bot = untrack(() => chatState.pageBot);
                                  if (bot) void chatRuntime.loadStandingWork(bot.id);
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
                            <ChatPage
                              account={account}
                              inFlightMode={settingsState.inFlightMode}
                              users={chatState.users}
                              models={shellState.models}
                              providers={shellState.providers}
                              vendors={vendors()}
                              groups={chatState.groups}
                              boards={[...boards.active(), ...boards.archived()]}
                              commands={commands}
                              pageEvents={pageEvents()}
                              fileEvents={fileEvents()}
                              taskEvents={taskEvents()}
                              threadRequest={threadRequest()}
                              chatView={chatView}
                              vaultEntries={settingsState.vault}
                              panes={panes}
                              leavingChat={leavingChat}
                              chat={chatState}
                              group={chatState.activeGroup}
                              groupApprovals={
                                chatState.activeGroup
                                  ? (chatState.groupApprovals[chatState.activeGroup.id] ?? [])
                                  : []
                              }
                              activities={shownActivities()}
                              groupWaitingOn={
                                chatState.activeGroup
                                  ? groupWaitingOn(chatState.activeGroup)
                                  : undefined
                              }
                              setChat={setChatState}
                              chatStatus={chatStatus}
                              canStop={canStop}
                              busyChat={busyChat}
                              activity={activity}
                              stoppedActivity={stoppedActivity}
                              shownActivity={shownActivity}
                              waitingOf={waitingOf}
                              waitingRunOf={waitingRunOf}
                              errorText={errorText}
                              focus={focus}
                              focusMessage={focusMessage}
                              setFocus={setFocus}
                              setFocusMessage={setFocusMessage}
                              screenOpen={screenOpen}
                              takeoverClaim={takeoverClaim}
                              setScreenOpen={setScreenOpen}
                              setTakeoverClaim={setTakeoverClaim}
                              isMobile={isMobile}
                              isWide={isWide}
                              chatSurface={chatSurface}
                              showChat={showChat}
                              needsSetup={needsSetup}
                              workspace={shellState.workspace}
                              readFailed={shellState.readFailed}
                              onRetryWorkspace={() => void retryWorkspace()}
                              failure={
                                <WorkspaceFailure
                                  busy={shellState.busy}
                                  onRetry={() => void retryWorkspace()}
                                />
                              }
                              setup={
                                <SetupPage
                                  account={account()}
                                  vendors={vendors()}
                                  busy={chatRuntime.providerWriting() || shellState.busy}
                                  error={errorText()}
                                  readFailed={shellState.readFailed}
                                  onRetryWorkspace={() => void retryWorkspace()}
                                  onConnectVendor={(input) => connectVendor(input)}
                                  onProvider={(input) => connectProvider(input)}
                                  onPreviewCatalog={previewCatalog}
                                  onPreviewProvider={previewProvider}
                                  onTestProvider={testProviderDraft}
                                />
                              }
                              sendMessage={sendMessage}
                              onBotModel={saveChatBotModel}
                              changeGroupMember={changeGroupMember}
                              changeGroupGrant={changeGroupGrant}
                              changeGroupSubscription={changeGroupSubscription}
                              leaveGroup={leaveGroup}
                              deleteGroup={deleteGroup}
                              stopRun={stopRun}
                              decideApproval={decideApproval}
                              decideQuestion={decideQuestion}
                              saveCredential={saveCredential}
                              grantCredential={grantCredential}
                              declineCredential={declineCredential}
                              allowAllApprovals={allowAllApprovals}
                              decideTakeover={decideTakeover}
                              cancelTakeover={cancelTakeover}
                              takeoverIntent={takeoverIntent}
                              clearTakeoverIntent={clearTakeoverIntent}
                              closeChat={closeChat}
                              openBotPanel={openBotPanel}
                              onCreatedBot={(bot, destination) => {
                                if (destination === "settings") void openBotDetails(bot);
                                else void openBotChat(bot);
                              }}
                              overview={view() === "bot-overview"}
                              onOpenOverview={route.openBotOverview}
                              onCloseOverview={route.closeBotOverview}
                              renderPanelResizer={() => (
                                <PaneResizer
                                  side="panel"
                                  layout={paneWidths}
                                  controls="bot-overview"
                                  label={t("pane.overview")}
                                  hint={t("pane.hint")}
                                />
                              )}
                              previewStandingWork={chatRuntime.previewStandingWork}
                              onStandingLoad={(bot) => void chatRuntime.loadStandingWork(bot, true)}
                              onStandingPause={(work, paused) =>
                                void chatRuntime.setStandingPaused(work, paused)
                              }
                              finishChatRetire={finishChatRetire}
                              notificationMuted={notificationMuted}
                              notificationBusy={notificationBusy}
                              onNotificationMute={setNotificationMuted}
                              onCreateBoard={() => setNewBoardOpen(true)}
                              onOpenBoardTask={(boardId, taskId) => {
                                openBoard(boardId);
                                openBoardTask(taskId);
                              }}
                              onOpenRun={runDetails.open}
                              onOpenPlugins={() => openPluginsTab("added")}
                              onOpenModelsSettings={openModelsSettings}
                              providerBusy={chatRuntime.providerWriting() || shellState.busy}
                              onConnectVendor={(input, options) => connectVendor(input, options)}
                              onConnectProvider={(input, options) =>
                                connectProvider(input, options)
                              }
                              onPreviewCatalog={previewCatalog}
                              onPreviewProvider={previewProvider}
                              onTestProvider={testProviderDraft}
                            />
                            <Show when={runDetailsEnabled() && runDetails.run()} keyed>
                              {(run) => (
                                <RunDetailsView
                                  run={run}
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
                            members={chatState.users.length}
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
                            onSpaceRenamed={handleSpaceRenamed}
                          />
                        </FaultBoundary>
                      </div>
                      <Show when={newBoardOpen()}>
                        <BoardFormSheet
                          account={account()}
                          bots={chatState.bots}
                          users={chatState.users}
                          commands={commands}
                          onClose={() => setNewBoardOpen(false)}
                          onCreated={(createdBoard) => {
                            setNewBoardOpen(false);
                            void boards.refresh().then(() => openBoard(createdBoard));
                          }}
                        />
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
        <HostApp />
      </Loading>
    </Show>
  );
}
