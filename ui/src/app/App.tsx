import {
  createEffect,
  createMemo,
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
import { createAccountActions } from "@/app/model/account";
import { installDesktopCompanion } from "@/app/model/desktopCompanion";
import { createEntityRefStore, entityRefEventInvalidates } from "@/app/model/entityRefStore";
import {
  atConnectRoute,
  bootApp,
  clearPendingAddComputerRequest,
  consumeAddComputerDeepLink,
  consumePhoneConnectDeepLink,
  deviceLoginReturnTo,
  hasPendingAddComputerRequest,
  initialConnectPair,
  readConnectPair,
  readDeviceRoute,
  rememberAddComputerRequest,
  syncEntryRoute,
} from "@/app/model/entry";
import { createAppNavigation } from "@/app/model/navigation";
import { createPreferences } from "@/app/model/preferences";
import { createAppReads } from "@/app/model/reads";
import { createRecordFeed } from "@/app/model/record";
import { createRoute } from "@/app/model/route";
import { createRunDetailsOverlay } from "@/app/model/runDetailsOverlay";
import { createSession } from "@/app/model/session";
import { emptyShellState, type ShellState } from "@/app/model/store";
import { createTaskCardController } from "@/app/model/taskCard";
import Boot from "@/app/shell/Boot";
import ConnectHintBanner from "@/app/shell/ConnectHintBanner";
import DesktopAppBanner from "@/app/shell/DesktopAppBanner";
import Offline from "@/app/shell/Offline";
import PageExpired from "@/app/shell/PageExpired";
import PaneResizer from "@/app/shell/PaneResizer";
import { createPaneWidths } from "@/app/shell/paneWidths";
import ReconnectNotice from "@/app/shell/ReconnectNotice";
import Roster from "@/app/shell/Roster";
import ThisComputerBanner from "@/app/shell/ThisComputerBanner";
import { BotAvatar } from "@/entities/bot";
import {
  desktopFiles,
  downloadFileInBrowser,
  FileLightbox,
  fileReaderKind,
  isSafeRasterImage,
  PdfPreview,
} from "@/entities/file";
import {
  BoardConfirmDialog,
  BoardFormSheet,
  BoardInfoDialog,
  type BoardSection,
  BoardSettingsSheet,
  BoardsPage,
  boardCommandError,
  createBoardsStore,
  TaskDialog,
} from "@/pages/boards";
import {
  AutomationsPage,
  attentionId,
  BotPanel,
  type BotTemplatePreviewResult,
  ChatPage,
  type ChatPageDeps,
  type ChatShellPorts,
  type ChatState,
  createChatRuntime,
  createTemplateLinks,
  DeleteBotDialog,
  emptyChatState,
  type GroupAction,
  GroupActionDialog,
  PlanPeekView,
  RunDetailsView,
  requestPageOpen,
  setDraft,
  unavailableTemplatePluginNames,
} from "@/pages/chat";
import { clearPendingPluginAddUrl, clearPendingPluginFocus, LibraryPage } from "@/pages/library";
import { SearchPage } from "@/pages/search";
import {
  clearComputerAddRequest,
  clearComputerDetailRequest,
  clearModelConfigRequest,
  clearPreferencesAnchorRequest,
  emptySettingsState,
  mergeEntries,
  requestComputerMcpDraft,
  SettingsPage,
  type SettingsState,
} from "@/pages/settings";
import { type VaultHead, VaultPage } from "@/pages/vault";
import {
  type BoardView,
  type Bot,
  Commands,
  computerComputeSupported,
  type Group,
  isLocalDeployment,
  type ResolvedEntity,
  webhookBaseOrigin,
  webhookReachability,
} from "@/shared/api";
import { appDownloadStateFrom } from "@/shared/client-apps";
import { openSpaceFileInDesktop, spacePageBridge } from "@/shared/desktop";
import { api } from "@/shared/http";
import { locale, t, useCatalog } from "@/shared/i18n";
import {
  browserConnectHintApplies,
  clearPwaShellCache,
  createDevicePushSetting,
  createPushSyncCoordinator,
  currentPushEnvironment,
  dismissBrowserConnectHint,
  dismiss as dismissPushHint,
  isStandalone,
  lastKnownDeploymentMode,
  PWA_PUSH_HINT_DISMISS_KEY,
  pushCapability,
  dismissed as pushHintDismissed,
  subscribeDismissSync,
  takeBrowserConnectHint,
  wasAppInstalled,
  watchAppInstalled,
} from "@/shared/lib/browser";
import {
  type AttentionGroups,
  EMPTY_ATTENTION_GROUPS,
  isSoloOwnerBoard,
  isSoloOwnerContainer,
  projectAttentionGroups,
  type TaskTarget,
  taskTargetFor,
} from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import {
  channelsEnabled,
  knownLabs,
  LAB_COPY,
  tempChatLinksEnabled,
  webhookTriggersEnabled,
} from "@/shared/lib/flags";
import { modelSourceLabel } from "@/shared/lib/models";
import {
  browserLocation,
  createHistoryDialog,
  normalizeDeviceCode,
  parseActionDsl,
  parseLandingQuery,
  returnToFromLocation,
} from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import { EntityRefProvider } from "@/shared/ui/Markdown";
import PushPromptBanner from "@/shared/ui/PushPromptBanner";
import { currentVoiceConfig, loadVoiceConfig, resetVoiceConfig } from "@/shared/voice";
import PageViewer from "@/widgets/page-viewer";

const ConsoleApp = lazy(() => import("@/pages/console"));
const ConnectRoute = lazy(() => import("@/app/entry/ConnectRoute"));
const DeviceRoute = lazy(() => import("@/app/entry/DeviceRoute"));
const SignedOutRoutes = lazy(() => import("@/app/entry/SignedOutRoutes"));
const BoardRequestsSheet = lazy(() => import("@/app/shell/BoardRequestsSheet"));
const GroupSettingsSheet = lazy(() => import("@/app/shell/GroupSettingsSheet"));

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
      if ("error" in patch && !("syncError" in patch)) {
        draft.syncError = false;
      }
    });
  }

  // What a failed read or command says, in the User's words.
  const errorText = () => (shellState.error ? messageFor(shellState.error) : null);

  const commands = new Commands();
  const voiceSpeechSupported = () => {
    if (typeof commands.connectionRevision === "function") commands.connectionRevision();
    return typeof commands.supportsVoiceSpeech === "function" && commands.supportsVoiceSpeech();
  };
  // One cached read of the Space's speech Models keeps the Bot voice picker,
  // Settings voice list, and read-aloud on the same TTS API without each
  // surface asking again.
  createEffect(
    () => shellState.account?.id ?? null,
    (account, previous) => {
      if (previous !== undefined && account !== previous) resetVoiceConfig();
    },
  );
  createEffect(
    () => [shellState.workspace, shellState.account?.id ?? null, voiceSpeechSupported()] as const,
    ([workspace, account, speech]) => {
      if (workspace !== "ready" || account === null || !speech) return;
      void loadVoiceConfig().catch(() => undefined);
    },
  );
  const {
    updateSettings,
    readPreferences,
    readInFlightMode,
    writeInFlightMode,
    readApprovalMode,
    writeApprovalMode,
    writeReviewModel,
    refreshApprovalPreferences,
    reset: resetPreferences,
  } = createPreferences({
    commands,
    settings: () => settingsState,
    setSettings: setSettingsState,
  });

  const reads = createAppReads({
    commands,
    chatState,
    settingsState,
    shellState,
    updateChat,
    updateSettings,
    updateShell,
    hostFallback: () => hostFallback(),
  });
  const {
    peopleEvents,
    setPeopleEvents,
    setProviderEvents,
    hostedSpace,
    deployment,
    setDeployment,
    publicPagesEnabled,
    setPublicPagesEnabled,
    hostIdentity,
    hostIdentityReading,
    readComputers,
    syncDesktopCapability,
    handleSpaceRenamed,
    refreshHostedInvitationCount,
    refreshInvitationCountOnFocus,
    consoleLinks,
    memberCount,
    soloLocal,
    lockedOutIfSignedOut,
    readHostIdentity,
    acceptHostIdentity,
    acceptSpaceSettings,
    spaceSettings,
    clearForSignedOut,
    resetHostedInvitationCount,
    invalidateComputers,
    sharedSettingsReads,
  } = reads;
  const pushSync = createPushSyncCoordinator();
  // The workspace's one device-push controller feeds the PWA banner, the
  // Automations prompt, and Settings, so one enable updates every surface.
  const devicePush = createDevicePushSetting({ sync: pushSync });
  const [pwaHintDismissed, setPwaHintDismissed] = createSignal(
    pushHintDismissed(PWA_PUSH_HINT_DISMISS_KEY),
  );
  onCleanup(
    subscribeDismissSync(PWA_PUSH_HINT_DISMISS_KEY, (dismissed) => setPwaHintDismissed(dismissed)),
  );
  // One shared read of every owned Bot's public template link: the Chat card,
  // the review drawer, and the Bot settings panel all read this map and refresh
  // it after a publish or revoke. A Local or non-serving Space reads nothing.
  const templateLinks = createTemplateLinks({
    commands,
    account: () => shellState.account,
    publicPagesEnabled,
    bots: () => chatState.bots,
  });

  let chatRuntime!: ReturnType<typeof createChatRuntime>;
  let recordFeed!: ReturnType<typeof createRecordFeed>;
  let session!: ReturnType<typeof createSession>;
  let desktopCompanion: ReturnType<typeof installDesktopCompanion> | undefined;
  let invalidateEntityRefs: (() => void) | null = null;
  // A resolved File reference opens the same root lightbox or reader a File
  // card does, above the current surface, without changing the route.
  const [fileOverlay, setFileOverlay] = createSignal<{
    kind: "lightbox" | "document" | "pdf";
    id: string;
    name: string;
  } | null>(null);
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
    initialConnectPair(),
  );
  // The one home-screen hint a successful browser connect leaves behind. It is
  // consumed on the first workspace render.
  const [homeConnectHint, setHomeConnectHint] = createSignal(false);
  // Once the browser confirms installation (from the banner, the Get the app
  // dialog, or the address bar), close the banner and remember the choice.
  onCleanup(
    watchAppInstalled(() => {
      if (!wasAppInstalled()) return;
      dismissBrowserConnectHint();
      setHomeConnectHint(false);
    }),
  );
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
  // Silently sync the User's active UI locale (`en-US` / `zh-CN`) to the Space
  // so external chat channels (WeChat and Telegram) follow the client language.
  let lastSyncedLocaleKey: string | null = null;
  createEffect(
    () => {
      const account = shellState.account;
      const currentLocale = locale();
      return account && shellState.workspace === "ready"
        ? { key: `${account.id}:${currentLocale}`, locale: currentLocale }
        : null;
    },
    (next) => {
      if (!next) {
        lastSyncedLocaleKey = null;
        return;
      }
      if (next.key === lastSyncedLocaleKey) return;
      lastSyncedLocaleKey = next.key;
      if (typeof api.setMyLocale === "function") {
        void api.setMyLocale(next.locale).catch(() => {});
      }
    },
  );
  // The shell's "Connect phone…" request: either the Local Space URL's
  // `#connect-phone` fragment or the menu event on an already-open page. Both
  // open Settings at Account and ask that pane to open its Connect phone
  // dialog; a signed-out page ignores the request.
  const [phoneConnectRequested, setPhoneConnectRequested] = createSignal(false);
  const [phoneConnectAutoOpen, setPhoneConnectAutoOpen] = createSignal(false);
  // A `neha://open?origin=...&action=add-computer` handoff arrives either as
  // `#add-computer` on initial load or as a shell event on an already-open
  // page. Persist the request in sessionStorage so a sign-in reload still
  // lands in Settings → Computers → Add once the workspace is ready.
  const [addComputerRequested, setAddComputerRequested] = createSignal(
    hasPendingAddComputerRequest(),
  );
  const [pendingDeleteBot, setPendingDeleteBot] = createSignal<Bot | null>(null);
  // The root fallback loads the Console lazily on demand, keeping it out
  // of the Space entry bundle.
  const [hostFallback, setHostFallback] = createSignal(false);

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
    boards: () => allBoards(),
    shell: shellState,
    allowPersonalProviders: () => settingsState.allowPersonalProviders,
    // A deployment config is readable signed out, so its Space name belongs
    // only to a signed-in reader; a signed-out page keeps its host fallback.
    hostedSpaceName: () =>
      hostedSpace()?.name ??
      (shellState.account !== null ? (deployment()?.space_name ?? null) : null),
    soloLocal,
    ready: () => session?.ready() ?? false,
    featureFlags: () => shellState.featureFlags,
    flagsLoaded: () => shellState.flagsStatus !== "idle",
    hasVisibleSpaceLabs: () =>
      knownLabs(
        shellState.labs.filter((lab) => lab.scope === "space"),
        LAB_COPY,
      ).length > 0,
  });
  const {
    isMobile,
    view,
    pluginsTab,
    pluginsTargetBot,
    pluginsReturnBot,
    setView,
    settingsOpen,
    searchOpen,
    strayPage,
    setStrayPage,
    settingsSection,
    newBotRequest,
    libraryEvents,
    libraryOpenings,
    taskEvents,
    boardEvents,
    boardContentEvents,
    boardOpenings,
    board,
    boardFocus,
    boardReveal,
    openBoard,
    closeBoard,
    clearBoardFocus,
    clearBoardReveal,
    groupMembersRequest,
    clearGroupMembersRequest,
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
    requestAccountFocus,
    leaveSettingsTo,
    openSearch,
    closeSearch,
    openSearchResult,
    chooseSettingsSection,
    closeBotPanel,
  } = route;

  function openChannelsSettings(): void {
    openSettings();
    chooseSettingsSection("channels");
  }

  // The Boards the roster and the Boards surfaces share. It reads when the
  // signed-in workspace is ready and again on every Board event.
  const boards = createBoardsStore({
    commands,
    ready: () => shellState.workspace === "ready" && shellState.account !== null,
    events: boardEvents,
    taskEvents,
  });
  const [newBoardOpen, setNewBoardOpen] = createSignal(false);
  // A tick for the Automations page: Automation and Run events can change
  // the rows and an open history without a manual reload.
  const [automationEvents, setAutomationEvents] = createSignal(0);
  // The Task form waiting for the Board it asked to create. It stays mounted
  // while the Board form covers it, so the answer returns straight to it.
  const [boardReturn, setBoardReturn] = createSignal<((created: string | null) => void) | null>(
    null,
  );
  // An explicit request to prepare a copy navigates to the Bot's Chat and leaves one
  // request; the Chat page decides whether to send it or show a quiet hint.
  const [templateShareRequest, setTemplateShareRequest] = createSignal<{
    bot: string;
    chat: string;
  } | null>(null);
  const [importedSkippedPlugins, setImportedSkippedPlugins] = createSignal<
    Record<string, readonly string[]>
  >({});
  let pendingNewBotTemplatePreview: BotTemplatePreviewResult | null = null;

  function recordImportedSkippedPlugins(botId: string, skipped?: readonly string[]): void {
    if (!skipped || skipped.length === 0) return;
    setImportedSkippedPlugins((current) => ({ ...current, [botId]: skipped }));
  }
  // The Group whose settings sheet is open, read once when the row menu opens
  // it so the sheet's fields start from that Group.
  const [groupSettings, setGroupSettings] = createSignal<Group | null>(null);
  // A Group row menu's leave or delete asks the shell to confirm it, so the
  // action reaches a Group that is not the one on screen.
  const [pendingGroupAction, setPendingGroupAction] = createSignal<{
    group: Group;
    action: GroupAction;
  } | null>(null);
  // Board row actions from the roster share the shell's settings sheet,
  // information dialog, and Archive/Delete confirmation.
  const [boardSettings, setBoardSettings] = createSignal<{
    board: string;
    tab: "settings" | "share";
  } | null>(null);
  const [boardInfo, setBoardInfo] = createSignal<string | null>(null);
  const [boardConfirm, setBoardConfirm] = createSignal<{
    board: BoardView;
    action: "archive" | "delete";
  } | null>(null);
  const allBoards = () => [...boards.active(), ...boards.archived()];
  // Open Group and Board sheets belong to the signed-in session that opened
  // them; switching or ending the session clears them so they never leak across.
  createEffect(
    () => shellState.account?.id ?? null,
    () => {
      setGroupSettings(null);
      setPendingGroupAction(null);
      setBoardSettings(null);
      setBoardInfo(null);
      setBoardConfirm(null);
    },
  );
  // Pending one-shot focus and add requests belong to one signed-in surface;
  // leaving that surface or the session drops them instead of replaying later.
  createEffect(
    () => settingsOpen(),
    (open, previous) => {
      if (previous === true && !open) {
        clearPendingPluginFocus();
        clearPendingPluginAddUrl();
        clearComputerAddRequest();
        clearComputerDetailRequest();
        clearModelConfigRequest();
        clearPreferencesAnchorRequest();
      }
    },
  );
  createEffect(
    () => view(),
    (next, previous) => {
      if (previous === "plugins" && next !== "plugins") {
        clearPendingPluginFocus();
        clearPendingPluginAddUrl();
      }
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
  // Plugins → Manual add routes pasted local MCP commands to an eligible
  // Personal Computer, so opening Plugins loads Computers and compute
  // capability lazily (without adding startup reads).
  createEffect(
    () => view() === "plugins",
    (plugins) => {
      if (plugins) {
        void readComputers().catch(() => undefined);
        void syncDesktopCapability().catch(() => undefined);
      }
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
  // for the conversation, the Bot panel and the frame classes.
  const libraryView = () => view() === "plugins";
  const boardSection = (): BoardSection | null =>
    view() === "boards"
      ? "boards"
      : view() === "all-tasks"
        ? "all-tasks"
        : view() === "board"
          ? "board"
          : null;
  // Cold surfaces stay mounted after their first open so an install or read in
  // flight survives leaving the surface, and a return never repeats the
  // first-open reads or loses the dialog's state. The route still owns what is
  // on screen; these latches only keep the surfaces loaded.
  const [libraryOpened, setLibraryOpened] = createSignal(false);
  const [automationsOpened, setAutomationsOpened] = createSignal(false);
  const [settingsOpened, setSettingsOpened] = createSignal(false);
  const [searchOpened, setSearchOpened] = createSignal(false);
  createEffect(
    () => [view(), settingsOpen(), searchOpen()] as const,
    ([nextView, open, searching]) => {
      if (nextView === "plugins") setLibraryOpened(true);
      if (nextView === "automations") setAutomationsOpened(true);
      if (open) setSettingsOpened(true);
      if (searching) setSearchOpened(true);
    },
  );
  // The latches belong to one signed-in visit: signing out drops them so the
  // next visit enters from the cold root again.
  createEffect(
    () => shellState.account,
    (account, previous) => {
      if (account !== null || previous === undefined) return;
      setLibraryOpened(false);
      setAutomationsOpened(false);
      setSettingsOpened(false);
      setSearchOpened(false);
    },
  );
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
  const { showChat, showManage, chatView, chatSurface, shellClass } = createChatShell({
    chat: chatState,
    workspace: () => shellState.workspace,
    view,
    strayPage,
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
    setPeopleEvents,
    setProviderEvents,
    setComputerEvents: route.setComputerEvents,
    setTaskEvents: route.setTaskEvents,
    setBoardEvents: route.setBoardEvents,
    setBoardContentEvents: route.setBoardContentEvents,
    setRuleEvents: route.setRuleEvents,
    refreshApprovalPreferences: () => {
      if (!settingsOpen() || settingsSection() !== "approvals") return;
      void refreshApprovalPreferences().catch(() => {});
    },
    refreshFeatureFlags: () => {
      recordFeed.refreshFeatureFlags();
    },
    // Only a Board this page knows, or the Board it has open, owns the Board
    // content stream. A conversation the page has not read yet could be an
    // ordinary Chat or Group arriving before the workspace lists; those events
    // keep their normal preview, unread, File, and live Card handling.
    isBoardConversation: (conversation) =>
      board() === conversation || allBoards().some((known) => known.board === conversation),
    boards: allBoards,
    tasks: boards.tasks,
    isArchivedConversation: (conversation) =>
      allBoards().some((known) => known.board === conversation && known.archived === true),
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
    clearSyncError: () => {
      if (shellState.syncError) updateShell({ error: null, syncError: false });
    },
    applyRecordEvent: (event) => {
      chatRuntime.recordHooks.applyRecordEvent(event);
      // Renames, deletions, and archive changes invalidate the resolved-entity
      // cache; hot Bot, Group, Board, Task, and File stores stay live in L0.
      if (entityRefEventInvalidates(event.kind)) invalidateEntityRefs?.();
      desktopCompanion?.onRecordEvent(event);
      if (event.kind.startsWith("neha.automation.") || event.kind === "neha.run.finished") {
        setAutomationEvents((count) => count + 1);
      }
      // A link published or revoked on this or another client changes what
      // the Card and the Bot settings panel show. A deleted Bot drops its
      // entry at once instead of waiting for the list read.
      if (
        event.kind === "neha.bot.template_link_published" ||
        event.kind === "neha.bot.template_link_revoked"
      ) {
        void templateLinks.refresh(event.data.bot).catch(() => {});
      } else if (event.kind === "neha.bot.deleted") {
        templateLinks.forget(event.data.bot);
      }
    },
    updateFlags: updateShell,
    onSpaceSettings: acceptSpaceSettings,
    applyLabFlag: (lab) => {
      setShellState((draft) => {
        draft.featureFlags[lab.key] = lab.enabled;
        const index = draft.labs.findIndex((existing) => existing.key === lab.key);
        if (index >= 0) draft.labs[index] = lab;
        else draft.labs.push(lab);
        draft.flagsStatus = "ready";
      });
    },
    openBoard: (boardId, thread, message) => {
      openBoard(boardId, {
        focus: thread
          ? { task: thread, tab: "tasks" }
          : message
            ? { message, tab: "tasks" }
            : { tab: "tasks" },
      });
    },
    onResumed: () => invalidateEntityRefs?.(),
  });
  // The one Task card above whichever surface the reader is on. It owns its
  // phone history step and closes on any move to another surface or session.
  // Created once the Chat runtime exists, because the route's screen reads it.
  const taskCard = createTaskCardController({
    isMobile,
    screen: route.screen,
    noteNavigation: route.noteNavigation,
  });
  // The Task card names the open Board it was opened from while the Board
  // list has not answered successfully, so a Task card over an unreadable
  // Board list still shows its Board's own permissions and name. Once the
  // list is ready, a Board missing from it (revoked, deleted, unreachable)
  // never comes back from the old snapshot.
  const taskDialogBoards = () => {
    const known = allBoards();
    const extra = taskCard.state()?.containerBoard ?? null;
    if (
      extra === null ||
      boards.status() === "ready" ||
      known.some((board) => board.board === extra.board)
    ) {
      return known;
    }
    return [...known, extra];
  };

  const {
    activity,
    addRule,
    attentionEntries,
    computerUpdates,
    digestAck,
    refreshAttention,
    chatProgress,
    chatStates,
    chatStatus,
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
    mutesLoaded,
    moveBotTo,
    setBotTools,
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
    selectChat,
    setFullAccess,
    setResponseMode,
    setScreenOpen,
    openControlRequest,
    selectGroup,
  } = chatRuntime;

  // Opens the chosen Bot's (or Primary Bot's) Chat with a starter prompt
  // waiting in the composer. Nothing is sent until the User presses Enter.
  async function startBotPrompt(prompt: string, targetBot?: Bot): Promise<void> {
    const accountId = shellState.account?.id;
    if (accountId === undefined) return;
    const owned = chatState.bots.filter((bot) => bot.owner === accountId);
    const bot =
      (targetBot !== undefined ? owned.find((known) => known.id === targetBot.id) : undefined) ??
      owned.find((known) => known.primary === true) ??
      owned[0];
    if (bot === undefined) return;
    await openBotChat(bot, {
      leaveSettingsTo: (chat) => {
        const existing = chatState.drafts[chat.id]?.trim() ?? "";
        const next = existing === "" ? prompt : `${existing}\n${prompt}`;
        setDraft(setChatState, chat.id, next, true);
      },
    });
    queueMicrotask(() =>
      document
        .querySelector<HTMLTextAreaElement>(".chat-pane:not(.chat-pane--retiring) .composer__input")
        ?.focus(),
    );
  }

  // Preparing a copy opens the Bot's 1:1 Chat and asks it to curate a clean
  // template. The Chat page sends the prompt only when nothing is running or
  // drafted; otherwise a quiet hint above the composer leaves the user's work
  // untouched.
  function shareAsTemplate(bot: Bot): void {
    const account = shellState.account;
    if (account === null || bot.owner !== account.id || bot.primary === true) return;
    const opened = openBotChat(bot, { replace: true });
    chatRuntime.closeBotPage();
    void opened.then(() => {
      const chat = chatState.chats.find((known) => known.bot === bot.id);
      if (chat) setTemplateShareRequest({ bot: bot.id, chat: chat.id });
    });
  }

  // The roster uses the same pending actions the sheet and digest count.
  const attentionGroups = createMemo<AttentionGroups>(() => {
    const account = shellState.account;
    if (account === null) return EMPTY_ATTENTION_GROUPS;
    return projectAttentionGroups({
      entries: attentionEntries(),
      outcomes: chatState.recentOutcomes,
      boards: allBoards(),
      groups: chatState.groups,
      account,
    });
  });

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
          if (target.thread) route.openGroupThread(group.id, target.thread);
          return;
        }
        if (chat) {
          selectView("chats");
          void selectChat(chat, null, target.message ?? null);
          return;
        }
        const boardFocus =
          target.thread || target.message
            ? {
                ...(target.thread ? { thread: target.thread } : {}),
                ...(target.message ? { message: target.message } : {}),
                tab: "tasks" as const,
              }
            : { tab: "tasks" as const };
        const knownBoard = allBoards().find((known) => known.board === target.chat);
        if (knownBoard) {
          openBoard(knownBoard.board, { focus: boardFocus });
          return;
        }
        void commands
          .command("board_show", { board: target.chat })
          .then((shown) => {
            if (shown && shown.standalone !== false) {
              openBoard(shown.board, { focus: boardFocus });
            }
          })
          .catch(() => {});
      });
      return stop;
    },
  );

  // The desktop shell's companion orb and Quick Ask bar mirror this Space's
  // Bots and relay quick messages directly into the same Space Record.
  desktopCompanion = installDesktopCompanion({
    commands,
    chatState,
    shellState,
    inFlightMode: () => settingsState.inFlightMode,
    openChat: async (chat, messageId) => {
      selectView("chats");
      await selectChat(chat, null, messageId ?? null);
    },
    openCompanionSettings: () => {
      openSettings();
      chooseSettingsSection("preferences");
    },
  });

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
      navigation.invalidate();
      setTemplateShareRequest(null);
      clearGroupMembersRequest();
      route.clearThreadRequest();
      clearBoardFocus();
      clearPendingPluginFocus();
      clearPendingPluginAddUrl();
      clearComputerAddRequest();
      clearComputerDetailRequest();
      clearModelConfigRequest();
      clearPreferencesAnchorRequest();
      taskCard.reset();
      route.reset();
    },
    resetBoards: () => {
      setNewBoardOpen(false);
      setBoardReturn(null);
      boards.reset();
    },
    resetPreferences,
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

  // The address bar names the entry the page shows. Reading it on every
  // history change keeps Back, Forward and a refresh on the page it names.
  function syncEntry(): void {
    syncEntryRoute(setAuthSecret, setAuthMode);
  }

  // Navigating between views or conversations after the workspace is ready is a
  // safe moment to pick up a compatible client build the Space already serves.
  let seenNavigationKey: string | null = null;
  createEffect(
    () =>
      ready()
        ? `${route.view()}|${chatState.activeChat?.id ?? ""}|${chatState.activeGroup?.id ?? ""}`
        : null,
    (key) => {
      if (key === null) {
        seenNavigationKey = null;
        return;
      }
      if (seenNavigationKey === null) {
        seenNavigationKey = key;
        return;
      }
      if (seenNavigationKey !== key) {
        seenNavigationKey = key;
        session.noteNavigated();
      }
    },
  );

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
    await bootApp({
      atConnectRoute,
      bootSpace,
      readDeviceRoute,
      session,
      setAuthMode,
      setDeployment,
      setHostFallback,
      setPendingDeviceCode,
      setPublicPagesEnabled,
      setReady,
      syncEntryRoute: syncEntry,
      updateSettings,
      loadConsole: () => useCatalog("console"),
    });
  }
  const navigation = createAppNavigation({
    commands,
    chatState,
    shellState,
    settingsState,
    route,
    chatRuntime,
    allBoards,
    taskCard,
    runDetails,
    deployment,
    setScreenOpen,
    setPendingDeleteBot,
  });
  const {
    openDesktop,
    botEntry,
    botIntent,
    clearBotIntent,
    openBotPanel,
    openBotDetails,
    requestDelete,
    closeMainSurface,
    deleteComputerName,
    manageErrorText,
    canCreateBot,
    newBotModel,
    openTaskCard,
    openTaskCardForTask,
    revealTaskSource,
    openGroupThreadTarget,
    openActionTarget,
    openLandingTarget,
    librarySection,
    openCreatedBot,
    openBoardTaskFromChat,
    openBoardRequest,
  } = navigation;

  function openEntityFile(entity: ResolvedEntity): void {
    if (isSafeRasterImage(entity.media_type)) {
      setFileOverlay({ kind: "lightbox", id: entity.id, name: entity.title });
      return;
    }
    const reader = fileReaderKind(entity.media_type, entity.title);
    if (reader !== null) {
      setFileOverlay({ kind: reader, id: entity.id, name: entity.title });
      return;
    }
    if (desktopFiles()) {
      void Promise.resolve(openSpaceFileInDesktop(entity.id, entity.title)).catch(() => {});
      return;
    }
    downloadFileInBrowser(entity.id, entity.title);
  }

  async function openResolvedEntity(entity: ResolvedEntity): Promise<void> {
    switch (entity.kind) {
      case "thread": {
        const containerId = entity.container_id;
        if (containerId === undefined) return;
        if (entity.container_kind === "board") {
          const linkedTask = boards
            .tasks()
            .find((task) => task.thread === entity.id && task.group === containerId);
          if (linkedTask !== undefined) {
            navigation.openTaskCard(
              {
                kind: "board",
                container: containerId,
                task: linkedTask.task,
                thread: entity.id,
              },
              { origin: "other" },
              linkedTask,
              allBoards().find((board) => board.board === containerId) ?? null,
            );
            return;
          }
          await navigation.openBoardTarget(containerId, { quiet: true });
          return;
        }
        if (chatState.groups.some((group) => group.id === containerId)) {
          await navigation.openGroupThreadTarget(containerId, entity.id);
        } else {
          await navigation.openGroupTarget(containerId, { quiet: true });
        }
        return;
      }
      case "task": {
        const target: TaskTarget = {
          kind: entity.container_kind === "board" ? "board" : "group",
          container: entity.container_id ?? "",
          task: entity.id,
          thread: entity.thread_id ?? "",
        };
        const snapshot = boards.tasks().find((task) => task.task === entity.id) ?? null;
        const containerBoard =
          allBoards().find((board) => board.board === (entity.container_id ?? "")) ?? null;
        navigation.openTaskCard(target, { origin: "other" }, snapshot, containerBoard);
        return;
      }
      case "group":
        await navigation.openGroupTarget(entity.id, { quiet: true });
        return;
      case "board":
        await navigation.openBoardTarget(entity.id, { quiet: true });
        return;
      case "bot": {
        let bot = chatState.bots.find((known) => known.id === entity.id);
        if (bot === undefined) {
          await chatRuntime.refreshBots();
          bot = chatState.bots.find((known) => known.id === entity.id);
        }
        if (bot !== undefined) await chatRuntime.openBotChat(bot);
        return;
      }
      case "page": {
        const conversation = chatState.activeGroup?.id ?? chatState.activeChat?.id;
        if (view() === "chats" && conversation !== undefined) {
          requestPageOpen(conversation, entity.id);
        } else {
          setStrayPage(entity.id);
        }
        return;
      }
      case "file":
        openEntityFile(entity);
        return;
    }
  }

  function openEntity(entity: ResolvedEntity): void {
    const run = () => {
      try {
        void openResolvedEntity(entity).catch(() => {});
      } catch {
        // A failed open stays quiet; the resolved reference remains readable.
      }
    };
    if (taskCard.state() !== null) {
      void taskCard.closeThen(run).catch(() => {});
    } else {
      run();
    }
  }

  const entityRefStore = createEntityRefStore({
    commands: {
      command: (_name, args) => commands.command("entity_resolve", args),
    },
    chatState: () => chatState,
    boards,
    open: openEntity,
    renderAvatar: (entity) =>
      entity.kind === "bot" ? (
        <BotAvatar name={entity.title} picture={entity.bot_picture} size="sm" showDot={false} />
      ) : null,
  });
  invalidateEntityRefs = () => entityRefStore.invalidate();
  createEffect(
    () => shellState.account?.id ?? null,
    (account, previous) => {
      if (previous !== undefined && account !== previous) entityRefStore.invalidate();
    },
  );

  // A profile request belongs to the settings surface it opened: leaving the
  // panel, a phone's Back, or any other surface drops it, so reopening the
  // same Bot's settings later never reopens an editor nobody asked for.
  createEffect(
    () => view() === "bots",
    (open) => {
      if (!open) clearBotIntent();
    },
  );
  const accountActions = createAccountActions({
    commands,
    chatState,
    shellState,
    updateChat,
    updateSettings,
    refreshBots,
    botsGeneration,
    runDetails,
    route: {
      screen: () => route.screen(),
      leaveSettingsTo: (next) => leaveSettingsTo(next),
    },
    openSettings: () => openSettings(),
    chooseSettingsSection: (section) => chooseSettingsSection(section),
    enter: (account) => enter(account),
    leaveSession: () => leaveSession(),
    deployment,
    setPendingDeviceCode: (code) => setPendingDeviceCode(code),
    settingsOpen: () => settingsOpen(),
    setSignOutError: (reason) => setSignOutError(reason),
  });
  const {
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
  } = accountActions;
  // A new Bot binds to the reader's own Personal Model when the Space has no
  // default Model. Name that Model beside the form fields so the binding is
  // never silent.
  const defaultPersonalModelLabel = () => {
    const id = newBotModel();
    if (id === undefined) return undefined;
    const model = shellState.models.find((known) => known.id === id);
    if (model === undefined) return undefined;
    return modelSourceLabel(model, shellState.models, shellState.providers, vendors());
  };
  // A signed-in entry returns to the workspace, not to the page the browser
  // still shows: /login and /setup hold no content once the sign-in lands.
  // The page was parsed with the signed-out HTML title, so load the signed-in
  // destination again instead of only replacing the address: the installed
  // client's Home Screen name comes from that initial HTML on iOS.
  function afterAuthed(): void {
    const destination =
      location.pathname === "/login" || location.pathname === "/setup"
        ? "/"
        : `${location.pathname}${location.search}${location.hash}`;
    void clearPwaShellCache().finally(() => browserLocation.replace(destination));
  }

  // An approved phone connect already owns its Session cookie, and the view
  // leaves this entry for the workspace itself; this entry has no shell to boot.
  function afterConnect(): void {
    // The approved view replaces the page with the workspace.
  }

  const homeConnectLocation = createMemo(() => {
    void route.view();
    void route.screen();
    void chatState.activeChat?.id;
    void chatState.activeGroup?.id;
    void route.threadRequest();
    return {
      origin: window.location.origin,
      protocol: window.location.protocol,
      hostname: window.location.hostname,
      href: window.location.href,
    };
  });

  // The roster's own notices, above its list. They stay there on every
  // viewport: a wide window that auto-opens the Primary Bot has no empty home
  // surface left to hold them.
  const pwaNotifyBannerVisible = createMemo(
    () =>
      shellState.workspace === "ready" &&
      shellState.account !== null &&
      !hostFallback() &&
      isStandalone() &&
      pushCapability(currentPushEnvironment()) === "ready" &&
      devicePush.state() === "off" &&
      (devicePush.permission() === "default" || devicePush.error() !== null || devicePush.busy()) &&
      mutesLoaded() &&
      !notificationMuted({ kind: "space" }) &&
      !pwaHintDismissed() &&
      !homeConnectHint(),
  );

  function dismissPwaPushHint() {
    dismissPushHint(PWA_PUSH_HINT_DISMISS_KEY);
    setPwaHintDismissed(true);
  }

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
            deployment={deployment()}
            downloads={appDownloadStateFrom(deployment())}
            location={homeConnectLocation()}
            onDismiss={() => {
              dismissBrowserConnectHint();
              setHomeConnectHint(false);
            }}
          />
        </Show>
        <Show when={pwaNotifyBannerVisible()}>
          <PushPromptBanner
            controller={devicePush}
            title={t("notify.prompt.pwa.title")}
            hint={t("notify.prompt.pwa.hint")}
            enableLabel={t("notify.prompt.enable")}
            enablingLabel={t("notify.prompt.enabling")}
            dismissLabel={t("notify.prompt.dismiss")}
            onDismiss={dismissPwaPushHint}
          />
        </Show>
        <ThisComputerBanner
          workspaceReady={shellState.workspace === "ready"}
          accountId={shellState.account?.id ?? null}
          commands={commands}
          spaceName={hostedSpace()?.name ?? deployment()?.space_name ?? null}
          onConnected={() => {
            void readComputers().catch(() => undefined);
            window.dispatchEvent(new Event("neha-computers-changed"));
          }}
        />
        <DesktopAppBanner
          workspaceReady={shellState.workspace === "ready"}
          accountId={shellState.account?.id ?? null}
          deployment={deployment()}
          suppressed={homeConnectHint()}
        />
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
      history.replaceState(
        null,
        "",
        `/login?return_to=${encodeURIComponent(target)}${location.hash}`,
      );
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
      void readPreferences().catch(() => {
        // A failed read keeps the defaults the composer and Settings show.
      });
    },
  );

  // The same entry reads the Host identity; the Hosted Space name comes from
  // `loadWorkspace()`'s `space_settings` read via `acceptSpaceSettings`.
  createEffect(
    () => (pendingDeviceCode() === undefined ? (shellState.account?.id ?? null) : null),
    (account) => {
      if (account === null) {
        // A read that started for the Account that just left must not answer
        // for the next one.
        clearForSignedOut();
        // The reader belongs to the Account that opened it; signing out or an
        // expired session drops it before another Account can see it.
        runDetails.reset();
        return;
      }
      void readHostIdentity();
    },
  );

  // Re-post the browser's existing Web Push subscription as soon as the
  // signed-in page opens, before (and without) the User visiting Settings.
  // The Notifications section shares this coordinator so opening Settings does
  // not repeat the subscribe POST and turning notifications off cancels any
  // older startup sync still in flight.
  createEffect(
    () => (hostFallback() ? null : (shellState.account?.id ?? null)),
    (account, previous) => {
      if (account === previous) return;
      devicePush.reset();
      if (account === null) return;
      void pushSync.syncExisting(currentPushEnvironment());
    },
  );

  // Probe GET /api/push only for a standalone app whose browser permission is
  // still undecided and whose prompt was not dismissed. A normal browser sends
  // zero extra push requests on cold start.
  createEffect(
    () => {
      const accountId = shellState.account?.id ?? null;
      if (
        accountId === null ||
        shellState.workspace !== "ready" ||
        hostFallback() ||
        !isStandalone() ||
        pushCapability(currentPushEnvironment()) !== "ready" ||
        devicePush.permission() !== "default" ||
        pwaHintDismissed()
      ) {
        return null;
      }
      return accountId;
    },
    (accountId) => {
      if (accountId !== null) void devicePush.initialise();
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
        resetHostedInvitationCount();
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

  // An Add Computer deep link waits through sign-in until the workspace is
  // ready, then opens Settings → Computers directly in the Add flow.
  createEffect(
    () =>
      [
        addComputerRequested(),
        ready(),
        offline(),
        shellState.workspace,
        shellState.account?.id ?? null,
      ] as const,
    ([requested, isReady, isOffline, workspace, account]) => {
      if (!requested || !isReady || isOffline || workspace !== "ready" || account === null) return;
      clearPendingAddComputerRequest();
      setAddComputerRequested(false);
      untrack(() => openComputerPairing());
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
    if (landing !== null) {
      const openFallback = () => {
        if (
          !route.isMobile() &&
          chatState.activeChat === null &&
          chatState.activeGroup === null &&
          route.view() === "chats"
        ) {
          const primaryChat = chatState.bots.find((bot) => bot.primary === true)?.viewer_chat;
          const fallback =
            (primaryChat
              ? chatState.chats.find((candidate) => candidate.id === primaryChat)
              : undefined) ?? chatState.chats[0];
          if (fallback) void chatRuntime.selectChat(fallback);
        }
      };
      if (target === null) {
        openFallback();
        return;
      }
      void openLandingTarget(target).then((opened) => {
        if (!opened) openFallback();
      });
      return;
    }
    const parsed = action === null ? null : parseActionDsl(action);
    if (parsed !== null) void openActionTarget(parsed);
  });

  onSettled(() => {
    consumePhoneConnectDeepLink(() => setPhoneConnectRequested(true));
    consumeAddComputerDeepLink(() => setAddComputerRequested(true));
    if (atConnectRoute()) setConnectPair(readConnectPair());
    setPendingDeviceCode(readDeviceRoute());
    syncEntry();
    window.addEventListener("popstate", readDeviceRouteIntoState);
    window.addEventListener("popstate", syncEntry);
    window.addEventListener("focus", refreshInvitationCountOnFocus);
    void boot();
  });

  // The shell's "Connect phone…" menu opens this Settings pane on a page that
  // is already showing the Space. A signed-out or non-Local page ignores it.
  onSettled(() => {
    const bridge = spacePageBridge();
    const stopPhone = bridge?.onOpenPhoneConnect?.(() => setPhoneConnectRequested(true));
    const stopAddComputer = bridge?.onAddComputerRequest?.(() => {
      rememberAddComputerRequest();
      setAddComputerRequested(true);
    });
    return () => {
      stopPhone?.();
      stopAddComputer?.();
    };
  });

  onSettled(() => () => {
    clearPendingPluginFocus();
    clearPendingPluginAddUrl();
    clearComputerAddRequest();
    clearComputerDetailRequest();
    clearModelConfigRequest();
    clearPreferencesAnchorRequest();
  });

  onCleanup(() => {
    invalidateComputers();
    pushSync.reset();
    navigation.dispose();
    chatRuntime.dispose();
    void commands.close();
    window.removeEventListener("popstate", readDeviceRouteIntoState);
    window.removeEventListener("popstate", syncEntry);
    window.removeEventListener("focus", refreshInvitationCountOnFocus);
  });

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
    billingUrl: () => consoleLinks()?.billing ?? null,
    account: () => shellState.account,
    attentionGroups: () => attentionGroups(),
    taskEvents: route.taskEvents,
    threadRequest: route.threadRequest,
    clearThreadRequest: route.clearThreadRequest,
    providerBusy,
    saveChatBotModel,
    previewProvider,
    testProvider: testProviderDraft,
  };
  const boardInbox = createHistoryDialog({
    isMobile,
    key: "BoardInbox",
    onClose: () => {
      void digestAck();
    },
  });

  // A Task form waiting on the Board form gets the answer (the created Board,
  // or null when the reader cancelled or navigated somewhere else).
  function closeBoardForm(created: string | null): void {
    setNewBoardOpen(false);
    const answer = untrack(boardReturn);
    setBoardReturn(null);
    answer?.(created);
  }

  // A Board row action reads the Board from the shell's own lists, so the
  // screens that follow see the latest name, archive state, and permissions.
  const boardById = (id: string | null | undefined) =>
    id === null || id === undefined
      ? null
      : (allBoards().find((known) => known.board === id) ?? null);

  // Board lifecycle writes refresh the lists and the open Board, and a deleted
  // Board that was on screen leaves it for the surface it was opened from.
  async function archiveBoard(target: BoardView): Promise<string | null> {
    try {
      await commands.command("board_archive", { board: target.board, archived: true });
      await boards.refresh();
      route.setBoardEvents((count) => count + 1);
      refreshAttention();
      return null;
    } catch (reason) {
      return boardCommandError(reason);
    }
  }

  async function restoreBoard(target: BoardView): Promise<string | null> {
    try {
      await commands.command("board_archive", { board: target.board, archived: false });
      await boards.refresh();
      route.setBoardEvents((count) => count + 1);
      refreshAttention();
      return null;
    } catch (reason) {
      return boardCommandError(reason);
    }
  }

  async function deleteBoard(target: BoardView): Promise<string | null> {
    try {
      await commands.command("board_delete", { board: target.board });
      await boards.refresh();
      route.setBoardEvents((count) => count + 1);
      refreshAttention();
      if (view() === "board" && board() === target.board) closeBoard();
      return null;
    } catch (reason) {
      return boardCommandError(reason);
    }
  }

  async function refreshBoardSheet(): Promise<void> {
    await boards.refresh();
    route.setBoardEvents((count) => count + 1);
  }

  // Automations are created and changed in conversation. Open the Bot's Chat
  // and leave a prompt the reader finishes; never send on their behalf or
  // replace an unfinished message.
  async function composeAutomation(bot: Bot, prefill: string): Promise<void> {
    await openBotChat(bot);
    const chat = chatState.chats.find((known) => known.bot === bot.id);
    if (chat === undefined) return;
    const draft = chatState.drafts[chat.id] ?? "";
    if (!draft.endsWith(prefill)) {
      setDraft(setChatState, chat.id, draft ? `${draft}\n${prefill}` : prefill, true);
    }
    queueMicrotask(() => {
      document.querySelector<HTMLTextAreaElement>(".composer__input")?.focus();
    });
  }

  const chatShellPorts = (account: ChatShellPorts["session"]["account"]): ChatShellPorts => {
    const surfaces = createChatSurfaces({
      shellBusy: () => shellState.busy,
      retryWorkspace: () => void retryWorkspace(),
      paneWidths,
    });
    return {
      soloLocal,
      publicPagesEnabled,
      templateLinks: {
        statusOf: templateLinks.statusOf,
        refresh: templateLinks.refresh,
      },
      featureFlags: () => shellState.featureFlags,
      session: { account },
      workspace: {
        state: () => shellState.workspace,
        readFailed: () => shellState.readFailed,
        syncError: () => shellState.syncError,
        error: errorText,
        retry: () => void retryWorkspace(),
        recheck: () => chatRuntime.recheckWorkspace(),
        models: () => shellState.models,
        providers: () => shellState.providers,
        quotaStatus: () => shellState.quotaStatus,
        refreshQuotaStatus: () => recordFeed.refreshQuotaStatus(),
        spaceSettings,
      },
      frame: { chatView, showChat, chatSurface },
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
        onCreateBoard: (onFinished) => {
          setBoardReturn(() => onFinished ?? null);
          setNewBoardOpen(true);
        },
        onOpenBoardTask: openBoardTaskFromChat,
        onOpenTaskRef: navigation.openTaskRef,
        onOpenRun: runDetails.open,
        onOpenPlan: runDetails.openPlan,
        onOpenPlugins: () => openPluginsTab("added"),
        onOpenModelsSettings: openModelsSettings,
        onOpenPersonalModelsSettings: openPersonalModelsSettings,
        onOpenApprovalsSettings: openApprovalsSettings,
        onOpenChannels: openChannelsSettings,
        onAutomations: () => selectView("automations"),
        onOpenComputers: openComputerPairing,
        onOpenAttentionSheet: () => boardInbox.show(),
        peopleEvents,
        onOpenAction: openActionTarget,
        onGroupSettings: (group) => setGroupSettings(group),
        groupMembersRequest,
        clearGroupMembersRequest,
        templateSharePrompt: templateShareRequest,
        clearTemplateSharePrompt: () => setTemplateShareRequest(null),
        onTemplateImported: (result) => {
          if (result.skipped_plugins && result.skipped_plugins.length > 0) {
            recordImportedSkippedPlugins(
              result.bot,
              importedSkippedPlugins()[result.bot] ?? result.skipped_plugins,
            );
          }
          return chatRuntime.openImportedBot(result);
        },
        onTemplateSkippedPlugins: (botId, skipped) => recordImportedSkippedPlugins(botId, skipped),
        skippedTemplatePluginsOf: (bot) => importedSkippedPlugins()[bot],
      },
    };
  };

  // The signed-in Chat surface: the shell object is built once per account, so
  // the composed surfaces (the workspace failure and its resizer) mount once.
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
                  <FaultBoundary>
                    <Loading fallback={<Boot />}>
                      {connectPair() === undefined ? (
                        <DeviceRoute
                          account={shellState.account}
                          config={deployment()}
                          deviceCode={untrack(() => pendingDeviceCode() ?? null)}
                          returnTo={deviceLoginReturnTo(pendingDeviceCode())}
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
                      )}
                    </Loading>
                  </FaultBoundary>
                }
              >
                <Show
                  when={shellState.account}
                  fallback={
                    <FaultBoundary>
                      <Loading fallback={<Boot />}>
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
                          onSignedOut={() => {
                            setDeployment((current) =>
                              current ? { ...current, account: null } : current,
                            );
                          }}
                        />
                      </Loading>
                    </FaultBoundary>
                  }
                >
                  {(account) => (
                    <EntityRefProvider value={entityRefStore}>
                      <div class={shellClass()} style={paneWidths.style()}>
                        <Roster
                          account={account()}
                          soloLocal={soloLocal()}
                          lockedOutIfSignedOut={lockedOutIfSignedOut()}
                          homeBanner={homeBanner()}
                          bots={chatState.bots}
                          allowPersonalProviders={
                            chatState.spacePolicy.allowPersonalProviders ??
                            settingsState.allowPersonalProviders
                          }
                          users={chatState.users}
                          chats={chatState.chats}
                          groups={chatState.groups}
                          workspaceFailed={shellState.workspace === "failed"}
                          readFailed={shellState.readFailed}
                          onRetryWorkspace={() => void retryWorkspace()}
                          activeChat={chatState.activeChat}
                          activeGroup={chatState.activeGroup}
                          previews={chatState.previews}
                          drafts={chatState.drafts}
                          statuses={chatStates()}
                          progress={chatProgress()}
                          groupStatuses={groupStates()}
                          groupProgress={groupProgress()}
                          groupWaitingOn={groupWaitingOn}
                          unread={chatState.unread}
                          mentionUnread={chatState.mentionUnread}
                          relevantPreviews={chatState.relevantPreviews}
                          onMarkUnread={(conversationId, unread) => {
                            if (unread) chatRuntime.setManualUnread(conversationId, true);
                            else chatRuntime.markConversationAllRead(conversationId);
                          }}
                          attention={attentionEntries()}
                          computerUpdates={computerUpdates()}
                          attentionGroups={attentionGroups()}
                          onOpenAttention={() => boardInbox.show()}
                          libraryOpen={libraryView()}
                          boards={boards.active()}
                          archivedBoards={boards.archived()}
                          boardSummaries={boardSummaries()}
                          activeBoardId={view() === "board" ? board() : null}
                          boardsOpen={view() === "boards"}
                          onCreateBoard={() => {
                            setBoardReturn(null);
                            setNewBoardOpen(true);
                          }}
                          allTasksOpen={view() === "all-tasks"}
                          automationsOpen={view() === "automations"}
                          computers={chatState.computers}
                          models={shellState.workspace === "ready" ? shellState.models : undefined}
                          providers={shellState.providers}
                          deploymentCredit={shellState.quotaStatus?.deployment_credit ?? null}
                          canCreateBot={canCreateBot()}
                          defaultPersonalModelLabel={defaultPersonalModelLabel()}
                          mobile={isMobile()}
                          collapsed={paneWidths.layout().rosterCollapsed}
                          onExpand={() => paneWidths.setRosterCollapsed(false)}
                          onCreateBot={(name, computer, picture, instructions, description) =>
                            createBot(
                              name,
                              computer,
                              picture,
                              instructions,
                              description,
                              newBotModel(),
                            )
                          }
                          commands={commands}
                          onTemplatePreview={(preview) => {
                            pendingNewBotTemplatePreview = preview;
                          }}
                          onCreateFromTemplate={async (file, name, computer, plugins) => {
                            const preview = pendingNewBotTemplatePreview;
                            pendingNewBotTemplatePreview = null;
                            try {
                              return await chatRuntime.importBotTemplate(
                                { file, name, computer, plugins },
                                (result) => {
                                  const skipped =
                                    preview !== null
                                      ? unavailableTemplatePluginNames(
                                          preview,
                                          result.skipped_plugins ?? [],
                                        )
                                      : (result.skipped_plugins ?? []);
                                  recordImportedSkippedPlugins(result.bot, skipped);
                                },
                              );
                            } finally {
                              pendingNewBotTemplatePreview = null;
                            }
                          }}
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
                              waiting && waiting.kind !== "control_request"
                                ? attentionId(waiting)
                                : null,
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
                              waiting && waiting.kind !== "control_request"
                                ? attentionId(waiting)
                                : null,
                            );
                          }}
                          onCreateGroup={(name, users, bots, isPublic, description) =>
                            createGroup(name, users, bots, isPublic, description)
                          }
                          onGroupSettings={(group) => setGroupSettings(group)}
                          onGroupAction={(group, action) =>
                            setPendingGroupAction({ group, action })
                          }
                          onGroupRestore={(group) => chatRuntime.archiveGroup(group, false)}
                          onStart={(bot) => void openBotChat(bot)}
                          onNameBot={() => void refreshComputers()}
                          onSearch={() => openSearch()}
                          searchOpen={searchOpen()}
                          newBotRequest={newBotRequest()}
                          onPlugins={() => selectView("plugins")}
                          onBoards={() => selectView("boards")}
                          onBoard={(known) => openBoard(known.board)}
                          onBoardSettings={(known, tab) =>
                            setBoardSettings({ board: known.board, tab })
                          }
                          onBoardInfo={(known) => setBoardInfo(known.board)}
                          onBoardArchive={(known) =>
                            setBoardConfirm({ board: known, action: "archive" })
                          }
                          onBoardRestore={(known) => restoreBoard(known)}
                          onBoardDelete={(known) =>
                            setBoardConfirm({ board: known, action: "delete" })
                          }
                          onAllTasks={() => selectView("all-tasks")}
                          onAutomations={() => selectView("automations")}
                          onSettings={() => openSettings()}
                          onOpenNotifications={() => openSettingsLink("notifications")}
                          onOpenConnect={() => setPhoneConnectRequested(true)}
                          onOpenRemoteAccess={
                            typeof spacePageBridge()?.spaceOpenRemoteAccess === "function"
                              ? () => void navigation.openRemoteAccess()
                              : undefined
                          }
                          onOpenComputers={openComputerPairing}
                          onSpaceSettings={() => {
                            openSettings();
                            chooseSettingsSection("members");
                          }}
                          hostedSpace={hostedSpace()}
                          consoleLinks={consoleLinks()}
                          deployment={deployment()}
                          updateAvailable={session.updateAvailable() !== null}
                          onSignOut={() => signOut()}
                          notificationMuted={notificationMuted}
                          notificationBusy={notificationBusy}
                          onNotificationMute={setNotificationMuted}
                        />
                        <Show when={boardInbox.open()}>
                          <FaultBoundary modal onClose={() => boardInbox.close()}>
                            <Loading fallback={null}>
                              <BoardRequestsSheet
                                entries={attentionEntries()}
                                outcomes={chatState.recentOutcomes}
                                boards={allBoards()}
                                groups={chatState.groups}
                                attentionGroups={attentionGroups()}
                                users={chatState.users}
                                bots={chatState.bots}
                                computers={chatState.computers}
                                computerUpdates={computerUpdates()}
                                account={account()}
                                commands={commands}
                                vaultEntries={settingsState.vault}
                                onOpenComputer={(computer) => {
                                  boardInbox.dismiss();
                                  openComputerSettings(computer);
                                }}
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
                                  const waiting =
                                    entry.kind !== "control_request" ? attentionId(entry) : null;
                                  if ("members" in conversation) {
                                    void selectGroup(conversation, waiting);
                                  } else {
                                    void selectChat(conversation, waiting);
                                  }
                                }}
                                onOpenOutcome={(outcome) => {
                                  boardInbox.dismiss();
                                  if (
                                    chatState.groups.some((group) => group.id === outcome.board)
                                  ) {
                                    void openGroupThreadTarget(outcome.board, outcome.thread, {
                                      replace: true,
                                    });
                                    return;
                                  }
                                  const snapshot =
                                    boards.tasks().find((task) => task.task === outcome.task) ??
                                    null;
                                  openTaskCard(
                                    {
                                      container: outcome.board,
                                      kind: "board",
                                      task: outcome.task,
                                      thread: outcome.thread,
                                    },
                                    {
                                      origin: "sheet",
                                      replaceHistory: true,
                                      initialTitle: outcome.title ?? undefined,
                                    },
                                    snapshot,
                                  );
                                }}
                                onOpenPage={(page, outcome) => {
                                  boardInbox.dismiss();
                                  if (
                                    chatState.groups.some((group) => group.id === outcome.board)
                                  ) {
                                    requestPageOpen(outcome.board, page);
                                    setView("chats");
                                    remember({
                                      chat: outcome.board,
                                      view: "chats",
                                      settings: false,
                                      search: false,
                                      section: null,
                                      bot: null,
                                    });
                                    const group = chatState.groups.find(
                                      (known) => known.id === outcome.board,
                                    );
                                    if (group) void selectGroup(group);
                                    return;
                                  }
                                  openBoard(outcome.board, {
                                    replace: true,
                                    focus: { tab: "library", page },
                                  });
                                }}
                                onChanged={() => refreshAttention()}
                                onMarkSeen={() => void digestAck()}
                                onControlRequest={async (bot, run, request, decision) => {
                                  await openControlRequest(bot, run, request, decision);
                                  // The Chat replaced the phone's sheet entry, so
                                  // hiding the sheet leaves no Back marker behind.
                                  boardInbox.dismiss();
                                }}
                                onClose={() => {
                                  boardInbox.close();
                                }}
                              />
                            </Loading>
                          </FaultBoundary>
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
                            <Show when={boardSection() !== null}>
                              <Loading fallback={null}>
                                <BoardsPage
                                  section={boardSection}
                                  soloLocal={soloLocal}
                                  publicPagesEnabled={publicPagesEnabled}
                                  boardId={board}
                                  focus={boardFocus()}
                                  reveal={boardReveal()}
                                  onClearBoardReveal={clearBoardReveal}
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
                                  attention={() => attentionEntries()}
                                  unreadThreads={() => chatState.unreadThreads}
                                  events={() => boardEvents() + boardContentEvents() + taskEvents()}
                                  openings={boardOpenings}
                                  pageEvents={pageEvents}
                                  notificationMuted={notificationMuted}
                                  notificationBusy={notificationBusy}
                                  onNotificationMute={setNotificationMuted}
                                  onNavigate={selectView}
                                  onOpenBoard={(known) => openBoard(known)}
                                  onCloseBoard={closeBoard}
                                  onOpenTask={openTaskCardForTask}
                                  onTaskCreated={() => {
                                    void boards.refresh();
                                    refreshAttention();
                                  }}
                                  onClearBoardFocus={clearBoardFocus}
                                  onOpenSource={(task) =>
                                    revealTaskSource(taskTargetFor(task, allBoards()))
                                  }
                                  onArchiveBoard={archiveBoard}
                                  onRestoreBoard={restoreBoard}
                                  onDeleteBoard={deleteBoard}
                                />
                              </Loading>
                            </Show>
                            <Show when={automationsOpened()}>
                              <Loading fallback={null}>
                                <AutomationsPage
                                  open={view() === "automations"}
                                  commands={commands}
                                  bots={chatState.bots}
                                  account={account()}
                                  soloLocal={soloLocal()}
                                  spacePaused={chatState.spacePolicy.automationsPaused}
                                  devicePush={devicePush}
                                  spaceMuted={notificationMuted({ kind: "space" })}
                                  mutesLoaded={mutesLoaded()}
                                  suppressNotifyHint={pwaNotifyBannerVisible()}
                                  events={automationEvents}
                                  webhookEnabled={webhookTriggersEnabled(shellState.featureFlags)}
                                  webhookReachability={webhookReachability()}
                                  webhookBaseOrigin={webhookBaseOrigin()}
                                  onOpenRemoteAccess={
                                    typeof spacePageBridge()?.spaceOpenRemoteAccess === "function"
                                      ? () => void navigation.openRemoteAccess()
                                      : undefined
                                  }
                                  onCompose={(bot, prefill) => void composeAutomation(bot, prefill)}
                                  onOpenBot={(bot) => void openBotDetails(bot, "automations")}
                                  onBack={() => selectView("chats")}
                                />
                              </Loading>
                            </Show>
                            <Show when={showManage()}>
                              <Loading fallback={null}>
                                <BotPanel
                                  initialTab={botEntry()}
                                  intent={botIntent()}
                                  onIntentHandled={clearBotIntent}
                                  soloLocal={soloLocal()}
                                  mobile={isMobile()}
                                  publicPagesEnabled={publicPagesEnabled()}
                                  account={account()}
                                  boards={[...boards.active(), ...boards.archived()]}
                                  commands={commands}
                                  vaultEvents={vaultEvents()}
                                  bot={chatState.pageBot}
                                  computer={chatState.pageComputer}
                                  computers={chatState.computers}
                                  models={shellState.models}
                                  providers={shellState.providers}
                                  voiceConfig={currentVoiceConfig()}
                                  deploymentCredit={
                                    shellState.quotaStatus?.deployment_credit ?? null
                                  }
                                  billingUrl={consoleLinks()?.billing ?? null}
                                  allowPersonalProviders={
                                    chatState.spacePolicy.allowPersonalProviders ??
                                    settingsState.allowPersonalProviders
                                  }
                                  vendors={vendors()}
                                  rules={chatState.rules}
                                  memories={chatState.memories}
                                  users={chatState.pageUsers}
                                  skills={chatState.pageSkills}
                                  mcps={chatState.pageMcps}
                                  packages={chatState.pagePackages}
                                  computeSupported={
                                    chatState.pageComputeSupported ||
                                    computerComputeSupported(settingsState.computersCapability)
                                  }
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
                                  onAccess={(access) =>
                                    updateBotAccess(access, { surfaceError: false })
                                  }
                                  onResponseMode={(mode) => setResponseMode(mode)}
                                  onToggleTools={(serverIds, skillIds, enabled) =>
                                    setBotTools(serverIds, skillIds, enabled)
                                  }
                                  onManagePlugins={(tab) =>
                                    openPluginsTab(tab ?? "added", chatState.pageBot?.id ?? null)
                                  }
                                  onShareAsTemplate={shareAsTemplate}
                                  templateLink={
                                    chatState.pageBot === null
                                      ? null
                                      : (templateLinks.statusOf(chatState.pageBot.id) ?? null)
                                  }
                                  onTemplateLinkChanged={(bot) => templateLinks.refresh(bot)}
                                  channelsEnabled={channelsEnabled(shellState.featureFlags)}
                                  tempChatEnabled={tempChatLinksEnabled(shellState.featureFlags)}
                                  onOpenChannels={openChannelsSettings}
                                  onOpenModelsSettings={openModelsSettings}
                                  onOpenPersonalModelsSettings={openPersonalModelsSettings}
                                  onOpenComputerSettings={openComputerSettings}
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
                                  onOpenComputers={openComputerPairing}
                                  onOpenAutomations={() => selectView("automations")}
                                  onFullAccess={(on) => setFullAccess(on)}
                                  onMove={(computer) => moveBotTo(computer)}
                                  onReset={() => resetWorkspace()}
                                  onRuleAdd={(rule) => addRule(rule)}
                                  onRulesRemove={(rules) => removeRules(rules)}
                                  onMemorySave={(write) => saveMemory(write)}
                                  onMemoryRemove={(memory) => removeMemory(memory)}
                                  standing={chatState.standing}
                                  onAutomationLoad={() => {
                                    const botId = untrack(() => chatState.pageBot?.id);
                                    if (botId) void chatRuntime.loadAutomations(botId);
                                  }}
                                  onAutomationHistory={(work) =>
                                    void chatRuntime.loadAutomationHistory(work)
                                  }
                                  onAutomationPause={(work, paused) =>
                                    void chatRuntime.setAutomationsPaused(work, paused)
                                  }
                                  onAutomationRun={(work) => void chatRuntime.runAutomation(work)}
                                  onAutomationRemove={chatRuntime.removeAutomation}
                                  onAutomationEdit={(work, field) =>
                                    void chatRuntime.editAutomation(work, field)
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
                              </Loading>
                            </Show>
                            <ChatSurface deps={chatPageDeps} account={account} />
                            {/* A Page whose own Chat, Group, and Board are gone opens
                                over the main area in the shell's viewer, as a reader
                                does. */}
                            <Show when={strayPage()}>
                              {(page) => (
                                <Loading fallback={null}>
                                  <PageViewer
                                    page={page()}
                                    commands={commands}
                                    account={account()}
                                    users={chatState.users}
                                    groups={chatState.groups}
                                    boards={allBoards()}
                                    soloLocal={soloLocal()}
                                    publicPagesEnabled={publicPagesEnabled()}
                                    pageEvents={pageEvents()}
                                    onClose={() => setStrayPage(null)}
                                  />
                                </Loading>
                              )}
                            </Show>
                            <Show when={runDetails.run()} keyed>
                              {(run) => (
                                <Show
                                  when={runDetails.plan()}
                                  fallback={
                                    <Loading fallback={null}>
                                      <RunDetailsView
                                        run={run}
                                        focusAction={runDetails.focusAction()}
                                        commands={commands}
                                        computers={chatState.computers}
                                        bots={chatState.bots}
                                        viewerIsAdmin={
                                          account().role === "owner" || account().role === "admin"
                                        }
                                        onClose={runDetails.close}
                                        onBack={runDetails.back}
                                        hasParent={runDetails.hasParent()}
                                        initialScrollTop={runDetails.restoreScroll()}
                                        onOpenRun={runDetails.open}
                                        onOpenSettingsModels={openModelsSettings}
                                      />
                                    </Loading>
                                  }
                                >
                                  {(source) => (
                                    <Loading fallback={null}>
                                      <PlanPeekView
                                        run={run}
                                        source={source()}
                                        initialScrollTop={runDetails.restoreScroll()}
                                        onViewRun={runDetails.viewRunFromPlan}
                                        onClose={runDetails.close}
                                      />
                                    </Loading>
                                  )}
                                </Show>
                              )}
                            </Show>
                          </main>
                          <Show when={libraryOpened()}>
                            <Loading fallback={null}>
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
                                vaultEntries={settingsState.vault}
                                vaultLoading={
                                  settingsState.vaultStatus === "idle" ||
                                  settingsState.vaultStatus === "loading"
                                }
                                onRefreshVault={() => void refreshVault()}
                                onOpenVaultSettings={() => openSettingsLink("vault")}
                                onStartBotPrompt={(prompt) => void startBotPrompt(prompt)}
                                onTryWithBot={(bot, prompt) => void startBotPrompt(prompt, bot)}
                                targetBotId={pluginsTargetBot}
                                returnToChatBotId={pluginsReturnBot}
                                onReturnToChat={(bot) => {
                                  selectView("chats");
                                  if (
                                    chatState.activeChat?.bot !== bot.id ||
                                    chatState.activeGroup !== null
                                  ) {
                                    void openBotChat(bot);
                                  }
                                }}
                                computers={() => chatState.computers}
                                computeSupported={() =>
                                  computerComputeSupported(settingsState.computersCapability)
                                }
                                onOpenComputerMcp={(computerId, snippet) => {
                                  requestComputerMcpDraft(computerId, snippet);
                                  openComputerSettings(computerId);
                                }}
                                onOpenComputerPairing={openComputerPairing}
                              />
                            </Loading>
                          </Show>
                          <Show when={searchOpened()}>
                            <Loading fallback={null}>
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
                            </Loading>
                          </Show>
                          <Show when={settingsOpened()}>
                            <Loading fallback={null}>
                              <SettingsPage
                                commands={commands}
                                state={settingsState}
                                setState={setSettingsState}
                                account={account}
                                setAccount={(next) => updateShell({ account: next })}
                                featureFlags={() => shellState.featureFlags}
                                chat={{
                                  computers: chatState.computers,
                                  bots: chatState.bots,
                                  users: chatState.users,
                                }}
                                shell={{
                                  providers: shellState.providers,
                                  models: shellState.models,
                                }}
                                setComputers={(list) =>
                                  updateChat({
                                    computers: list,
                                    ...(chatState.pageComputer === null
                                      ? {}
                                      : {
                                          pageComputer:
                                            list.find(
                                              (item) => item.id === chatState.pageComputer?.id,
                                            ) ?? chatState.pageComputer,
                                        }),
                                    ...(chatState.activeComputer === null
                                      ? {}
                                      : {
                                          activeComputer:
                                            list.find(
                                              (item) => item.id === chatState.activeComputer?.id,
                                            ) ?? chatState.activeComputer,
                                        }),
                                  })
                                }
                                setProvidersModels={(providers, models) =>
                                  updateShell({ providers, models })
                                }
                                readComputers={readComputers}
                                sharedReads={sharedSettingsReads}
                                pushSync={pushSync}
                                devicePush={devicePush}
                                refreshVault={refreshVault}
                                computerEvents={computerEvents}
                                ruleEvents={ruleEvents}
                                open={settingsOpen}
                                section={settingsSection}
                                mobile={isMobile}
                                onSection={(next) => chooseSettingsSection(next)}
                                onClose={closeSettings}
                                requestAccountFocus={requestAccountFocus}
                                sectionHead={() => vaultHead()}
                                vaultPanel={() => (
                                  <Loading fallback={null}>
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
                                  </Loading>
                                )}
                                onOpenDesktop={(bot) => void openDesktop(bot)}
                                onSessionExpired={leaveSession}
                                onLeaveSpace={completeSpaceLeave}
                                onEnterDeviceCode={openDeviceEntry}
                                autoOpenPhoneConnect={phoneConnectAutoOpen}
                                signOut={signOut}
                                signOutEverywhere={signOutEverywhere}
                                spaceMuted={notificationMuted({ kind: "space" })}
                                onSpaceMuted={(muted) =>
                                  setNotificationMuted({ kind: "space" }, muted)
                                }
                                loadMutes={loadMutes}
                                notificationMuted={notificationMuted}
                                notificationBusy={notificationBusy}
                                onNotificationMute={setNotificationMuted}
                                boards={allBoards()}
                                groups={chatState.groups}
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
                                  acceptHostIdentity(identity);
                                }}
                                lockedOutIfSignedOut={lockedOutIfSignedOut()}
                                labs={shellState.labs}
                                flagsStatus={shellState.flagsStatus}
                                onSetLab={(key, enabled) => recordFeed.setLabFlag(key, enabled)}
                                onRetryFlags={() => recordFeed.loadFeatureFlags()}
                              />
                            </Loading>
                          </Show>
                          <Show when={newBoardOpen()}>
                            <Loading fallback={null}>
                              <BoardFormSheet
                                account={account()}
                                soloLocal={soloLocal()}
                                bots={chatState.bots}
                                users={chatState.users}
                                computers={chatState.computers}
                                commands={commands}
                                onOpenBotMemory={(botId) => {
                                  const known = chatState.bots.find((bot) => bot.id === botId);
                                  if (known) {
                                    closeBoardForm(null);
                                    void openBotDetails(known, "memory");
                                  }
                                }}
                                onOpenBotModel={(botId) => {
                                  const known = chatState.bots.find((bot) => bot.id === botId);
                                  if (known) {
                                    closeBoardForm(null);
                                    void openBotDetails(known, "info");
                                  }
                                }}
                                onClose={() => closeBoardForm(null)}
                                onCreated={(createdBoard) => {
                                  // A Board created from the Task form returns to
                                  // that form with the new Board selected instead
                                  // of navigating away.
                                  if (untrack(boardReturn)) {
                                    void boards.refresh().then(() => closeBoardForm(createdBoard));
                                    return;
                                  }
                                  setNewBoardOpen(false);
                                  void boards.refresh().then(() => openBoard(createdBoard));
                                }}
                              />
                            </Loading>
                          </Show>
                        </FaultBoundary>
                      </div>
                      {/* One Task card above whichever surface the reader is
                      on. It reads the same Space state and callbacks as the
                      Board and All Tasks lists, and closes before any
                      navigation it starts. The cold dialog loads on demand. */}
                      <Show keyed when={taskCard.state()}>
                        {(card) => (
                          <FaultBoundary modal onClose={() => taskCard.close()}>
                            <Loading fallback={null}>
                              <TaskDialog
                                target={card.target}
                                initialTask={card.initialTask}
                                initialTitle={card.initialTitle}
                                account={account()}
                                boards={taskDialogBoards()}
                                groups={chatState.groups}
                                users={chatState.users}
                                bots={chatState.bots}
                                computers={chatState.computers}
                                credentials={Object.values(chatState.requests)}
                                vaultEntries={settingsState.vault}
                                approvalDecisions={() => chatState.approvalDecisions}
                                commands={commands}
                                events={() => boardEvents() + boardContentEvents() + taskEvents()}
                                pageEvents={pageEvents()}
                                peopleEvents={peopleEvents()}
                                soloLocal={soloLocal()}
                                publicPagesEnabled={publicPagesEnabled()}
                                onVaultChanged={refreshVault}
                                onOpenBotChat={(bot) => {
                                  const known = chatState.bots.find((row) => row.id === bot);
                                  if (!known) return;
                                  void taskCard.closeThen(() => {
                                    void openBotChat(known);
                                  });
                                }}
                                onOpenBotComputerSettings={(bot) => {
                                  const known = chatState.bots.find((row) => row.id === bot);
                                  if (!known) return;
                                  void taskCard.closeThen(() => {
                                    openBotPanel(known, "computer");
                                  });
                                }}
                                onOpenComputers={() => {
                                  void taskCard.closeThen(() => {
                                    openComputerPairing();
                                  });
                                }}
                                onOpenApprovalsSettings={() => {
                                  void taskCard.closeThen(() => {
                                    openApprovalsSettings();
                                  });
                                }}
                                onOpenModelsSettings={() => {
                                  void taskCard.closeThen(() => {
                                    openModelsSettings();
                                  });
                                }}
                                onOpenAction={(target) => {
                                  if (target.kind === "remote_access") {
                                    return openActionTarget(target);
                                  }
                                  return taskCard.closeThen(() => openActionTarget(target));
                                }}
                                onOpenTaskRef={(reference) =>
                                  taskCard.closeThen(() => navigation.openTaskRef(reference))
                                }
                                onOpenSource={(target) => revealTaskSource(target)}
                                onClose={() => taskCard.close()}
                                onTaskChanged={() => {
                                  refreshAttention();
                                }}
                                outsideFilter={card.options.outsideFilter}
                                onRegisterBack={(handler) => taskCard.registerBack(handler)}
                                nextRequest={null}
                                readSeqs={chatState.readSeqs}
                                readBaselineSeq={chatState.readBaselineSeq}
                                unreadThreads={chatState.unreadThreads}
                                onMarkThreadRead={(conversationId, threadId, upToSeq) =>
                                  chatRuntime.markThreadRead(conversationId, threadId, upToSeq)
                                }
                                onActiveThreadChange={(threadId) =>
                                  chatRuntime.setActiveThreadId(threadId)
                                }
                              />
                            </Loading>
                          </FaultBoundary>
                        )}
                      </Show>
                      <Show keyed when={groupSettings()}>
                        {(group) => (
                          <FaultBoundary modal onClose={() => setGroupSettings(null)}>
                            <Loading fallback={null}>
                              <GroupSettingsSheet
                                group={group}
                                onSave={(name, description) =>
                                  updateGroupDetails(group.id, name, description)
                                }
                                onSaved={() => setGroupSettings(null)}
                                onClose={() => setGroupSettings(null)}
                              />
                            </Loading>
                          </FaultBoundary>
                        )}
                      </Show>
                      <Show keyed when={pendingGroupAction()}>
                        {(pending) => (
                          <FaultBoundary modal onClose={() => setPendingGroupAction(null)}>
                            <Loading fallback={null}>
                              <GroupActionDialog
                                action={pending.action}
                                groupName={pending.group.name}
                                onConfirm={async () => {
                                  const refused =
                                    pending.action === "leave"
                                      ? await chatRuntime.leaveGroup(pending.group)
                                      : pending.action === "archive"
                                        ? await chatRuntime.archiveGroup(pending.group, true)
                                        : await chatRuntime.deleteGroup(pending.group);
                                  if (refused === null) refreshAttention();
                                  return refused;
                                }}
                                onClose={() => setPendingGroupAction(null)}
                              />
                            </Loading>
                          </FaultBoundary>
                        )}
                      </Show>
                      <Show when={boardSettings()}>
                        {(pending) => (
                          <Show when={boardById(pending().board)}>
                            {(board) => (
                              <FaultBoundary modal onClose={() => setBoardSettings(null)}>
                                <Loading fallback={null}>
                                  <BoardSettingsSheet
                                    board={board}
                                    account={account()}
                                    users={chatState.users}
                                    bots={chatState.bots}
                                    computers={chatState.computers}
                                    commands={commands}
                                    soloLocal={soloLocal()}
                                    initialTab={pending().tab}
                                    onRefresh={refreshBoardSheet}
                                    onClose={() => setBoardSettings(null)}
                                  />
                                </Loading>
                              </FaultBoundary>
                            )}
                          </Show>
                        )}
                      </Show>
                      <Show when={boardInfo()}>
                        {(id) => (
                          <Show when={boardById(id())}>
                            {(board) => (
                              <FaultBoundary modal onClose={() => setBoardInfo(null)}>
                                <Loading fallback={null}>
                                  <BoardInfoDialog
                                    board={board()}
                                    users={chatState.users}
                                    soloLocal={soloLocal()}
                                    onClose={() => setBoardInfo(null)}
                                  />
                                </Loading>
                              </FaultBoundary>
                            )}
                          </Show>
                        )}
                      </Show>
                      <Show keyed when={boardConfirm()}>
                        {(pending) => (
                          <BoardConfirmDialog
                            board={pending.board}
                            action={pending.action}
                            onConfirm={() =>
                              pending.action === "archive"
                                ? archiveBoard(pending.board)
                                : deleteBoard(pending.board)
                            }
                            onClose={() => setBoardConfirm(null)}
                          />
                        )}
                      </Show>
                      {/* The dialog reads the Bot it was opened with, never the
                      signal that closes it: a keyed Show hands it the value,
                      so clearing the signal swaps the dialog out instead of
                      re-running its effects with a null Bot. */}
                      <Show keyed when={pendingDeleteBot()}>
                        {(bot) => (
                          <FaultBoundary modal onClose={() => setPendingDeleteBot(null)}>
                            <Loading fallback={null}>
                              <DeleteBotDialog
                                bot={bot}
                                status={chatStates()[bot.chat] ?? "idle"}
                                computerName={deleteComputerName(bot)}
                                onConfirm={() => deleteBot(bot.id)}
                                onClose={() => setPendingDeleteBot(null)}
                              />
                            </Loading>
                          </FaultBoundary>
                        )}
                      </Show>
                      <ReconnectNotice commands={commands} />
                      <Show keyed when={fileOverlay()}>
                        {(overlay) =>
                          overlay.kind === "lightbox" ? (
                            <FileLightbox
                              id={overlay.id}
                              name={overlay.name}
                              onClose={() => setFileOverlay(null)}
                            />
                          ) : (
                            <PdfPreview
                              id={overlay.id}
                              name={overlay.name}
                              document={overlay.kind === "document"}
                              onClose={() => setFileOverlay(null)}
                            />
                          )
                        }
                      </Show>
                    </EntityRefProvider>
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
      <FaultBoundary>
        <Loading fallback={<Boot />}>
          <ConsoleApp />
        </Loading>
      </FaultBoundary>
    </Show>
  );
}
