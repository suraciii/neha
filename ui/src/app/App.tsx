import { Portal } from "@solidjs/web";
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
import { createBoardDialogs } from "@/app/model/boardDialogs";
import { installDesktopCompanion } from "@/app/model/desktopCompanion";
import { createEntityNavigation, type EntityFileOverlay } from "@/app/model/entityNavigation";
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
import { createTaskCardController, screenKey } from "@/app/model/taskCard";
import type { TriageConversationTarget } from "@/app/shell/BoardRequestsSheet";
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
import { FileLightbox, PdfPreview } from "@/entities/file";
import {
  BoardConfirmDialog,
  BoardFormSheet,
  BoardInfoDialog,
  type BoardSection,
  BoardSettingsSheet,
  BoardsPage,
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
  DirectRunDetailSheet,
  emptyChatState,
  type GroupAction,
  GroupActionDialog,
  RunDetailsView,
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
  createCompanionSettingsController,
  emptySettingsState,
  mergeEntries,
  requestComputerMcpDraft,
  requestPreferencesAnchor,
  SettingsPage,
  type SettingsSectionHead,
  type SettingsState,
} from "@/pages/settings";
import { type VaultHead, VaultPage } from "@/pages/vault";
import {
  type Bot,
  Commands,
  computerComputeSupported,
  type Group,
  isLocalDeployment,
  type RunListItem,
  webhookBaseOrigin,
  webhookReachability,
} from "@/shared/api";
import { appDownloadStateFrom } from "@/shared/client-apps";
import { spacePageBridge } from "@/shared/desktop";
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
  persistDraft,
  pushCapability,
  dismissed as pushHintDismissed,
  subscribeDismissSync,
  takeBrowserConnectHint,
  wasAppInstalled,
  watchAppInstalled,
} from "@/shared/lib/browser";
import { computerUpdateBlocksConnection } from "@/shared/lib/computers";
import {
  type AttentionGroups,
  EMPTY_ATTENTION_GROUPS,
  isSoloOwnerBoard,
  isSoloOwnerContainer,
  locateBoardRequestTask,
  projectAttentionGroups,
  revokedBoardIdForViewer,
  setSpaceExternalOrigin,
  taskTargetFor,
} from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import {
  channelsEnabled,
  LAB_COPY,
  hasLabsSection as labsSectionVisible,
  tempChatLinksEnabled,
  webhookTriggersEnabled,
} from "@/shared/lib/flags";
import { modelSourceLabel } from "@/shared/lib/models";
import {
  type BoundedHistoryBackHandle,
  browserLocation,
  createHistoryDialog,
  normalizeDeviceCode,
  parseActionDsl,
  parseLandingQuery,
  returnToFromLocation,
  stepHistoryBackBounded,
  stepHistoryBounded,
} from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import Icon from "@/shared/ui/Icon";
import { EntityRefProvider } from "@/shared/ui/Markdown";
import PushPromptBanner, {
  createPushPromptAttempt,
  pushPromptPermissionAllows,
} from "@/shared/ui/PushPromptBanner";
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
  const companionSettings = createCompanionSettingsController();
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
  // The configured external HTTPS origin decides whether copied Thread links
  // are stable Space URLs or permanent internal `neha:thread/<id>` URIs.
  createEffect(
    () => deployment()?.external_origin ?? null,
    (origin) => setSpaceExternalOrigin(origin),
  );
  onCleanup(() => setSpaceExternalOrigin(null));
  const pushSync = createPushSyncCoordinator();
  // The workspace's one device-push controller feeds the PWA banner, the
  // Automations prompt, and Settings, so one enable updates every surface.
  const devicePush = createDevicePushSetting({ sync: pushSync });
  // Stable getter-backed views keep SettingsPage reads fine-grained without
  // allocating fresh prop objects or over-subscribing to sibling store fields.
  const settingsChat = {
    get computers() {
      return chatState.computers;
    },
    get bots() {
      return chatState.bots;
    },
    get users() {
      return chatState.users;
    },
  };
  const settingsShell = {
    get providers() {
      return shellState.providers;
    },
    get models() {
      return shellState.models;
    },
  };
  const [pwaHintDismissed, setPwaHintDismissed] = createSignal(
    pushHintDismissed(PWA_PUSH_HINT_DISMISS_KEY),
  );
  const pwaPromptAttempt = createPushPromptAttempt(() => devicePush);
  onCleanup(
    subscribeDismissSync(PWA_PUSH_HINT_DISMISS_KEY, (dismissed) => {
      setPwaHintDismissed(dismissed);
      if (dismissed) pwaPromptAttempt.reset();
    }),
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
  let navigation!: ReturnType<typeof createAppNavigation>;
  let dismissUnrecordedOverlays: () => void = () => {};
  let desktopCompanion: ReturnType<typeof installDesktopCompanion> | undefined;
  let invalidateEntityRefs: (() => void) | null = null;
  // A resolved File reference opens the same root lightbox or reader a File
  // card does, above the current surface, without changing the route.
  const [fileOverlay, setFileOverlayState] = createSignal<EntityFileOverlay | null>(null);
  // The Board request inbox is an overlay over the Chat; a pending Composer
  // focus request must not land behind it.
  const [boardInboxOpen, setBoardInboxOpen] = createSignal(false);
  // The triage deck stays mounted behind the shell's return bar while the
  // reader visits a full conversation or takes control of a screen.
  const [triageSuspended, setTriageSuspended] = createSignal(false);
  const [triageSuspendMode, setTriageSuspendMode] = createSignal<"conversation" | "control">(
    "conversation",
  );
  const [triageReturn, setTriageReturn] = createSignal<{
    remaining: number;
    currentHandled: boolean;
  } | null>(null);
  const [triageStatus, setTriageStatus] = createSignal<string | null>(null);
  let triageStatusTimer: number | undefined;
  let pendingTriageResume: BoundedHistoryBackHandle | null = null;
  let triageBackHandler: (() => boolean) | null = null;
  // Set only while the return bar is unwinding history to the deck; manual
  // Backs inside Settings, a conversation, or an inner overlay must not resume.
  let resumingTriage = false;
  let triageResumeHops = 0;
  const MAX_TRIAGE_RESUME_HOPS = 4;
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
    flagsLoaded: () => shellState.flagsStatus !== "idle" && companionSettings.ready(),
    hasLabsSection: () =>
      labsSectionVisible({
        labs: shellState.labs,
        copyMap: LAB_COPY,
        soloLocal: soloLocal(),
        desktop: companionSettings.desktop(),
        companionSupported: companionSettings.settings()?.supported === true,
        flagsStatus: shellState.flagsStatus,
      }),
    dismissUnrecordedOverlays: () => dismissUnrecordedOverlays(),
    openTriage: () => openTriageFromShortcut(),
    triageSuspended: () => triageSuspended(),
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

  // A File preview over the shell is a modal of its own: on a phone it takes
  // one history step over the surface beneath (including an open Task card),
  // so system Back closes the preview before that surface.
  const fileOverlayDialog = createHistoryDialog({
    isMobile,
    key: "FileOverlay",
    onClose: () => setFileOverlayState(null),
    onStaleStep: () => untrack(fileOverlay) === null,
  });

  // A File preview belongs to the surface that opened it: ending the session,
  // signing out, or moving to another surface drops it with its history step
  // instead of leaving the old File over the next screen.
  function resetFileOverlay(): void {
    fileOverlayDialog.leave();
    setFileOverlayState(null);
  }

  function showFileOverlay(overlay: EntityFileOverlay): void {
    fileOverlayDialog.show();
    setFileOverlayState(overlay);
  }

  function closeFileOverlay(): void {
    if (fileOverlay() === null) return;
    fileOverlayDialog.close();
  }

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
    onBoardsSynced: (ids) => {
      chatRuntime?.threadCache.evictMissingThreads("board", ids);
    },
  });
  // A tick for the Automations page: Automation and Run events can change
  // the rows and an open history without a manual reload.
  const [automationEvents, setAutomationEvents] = createSignal(0);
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
  const allBoards = () => [...boards.active(), ...boards.archived()];
  // The roster's solo-home guard needs confirmed Board lists; a first read in
  // flight or failed with no cached rows is unknown, not empty. Once any cached
  // Board exists, keep both lists visible through a failed background refresh.
  const boardsKnown = () =>
    boards.status() === "ready" || boards.active().length > 0 || boards.archived().length > 0;
  // Open Group and Board sheets belong to the signed-in session that opened
  // them; switching or ending the session clears them so they never leak across.
  createEffect(
    () => shellState.account?.id ?? null,
    () => {
      setGroupSettings(null);
      setPendingGroupAction(null);
      boardDialogs.resetDialogs();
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
  const pluginSectionActive = () => settingsOpen() && settingsSection() === "plugins";
  createEffect(
    () => pluginSectionActive(),
    (active, previous) => {
      if (previous === true && !active) {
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
    const uncertain = chatRuntime.connectionUncertain();
    for (const known of allBoards()) {
      const runs = chatState.runs[known.board]?.active;
      const runActive =
        !uncertain &&
        runs !== undefined &&
        Object.values(runs).some((step) => step === "queued" || step === "running");
      summaries[known.board] = { working: runActive, openCount: 0 };
    }
    for (const task of boards.tasks()) {
      const summary = summaries[task.group];
      if (!summary) continue;
      if (!uncertain && task.state === "claimed") summary.working = true;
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
    () => ["board", "all-tasks"].includes(view()),
    (boards) => {
      if (boards) void readComputers().catch(() => undefined);
    },
  );
  // Plugins → Manual add routes pasted local MCP commands to an eligible
  // Personal Computer, so opening Plugins loads Computers and compute
  // capability lazily (without adding startup reads).
  createEffect(
    () => pluginSectionActive(),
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
  const boardSection = (): BoardSection | null =>
    view() === "all-tasks" ? "all-tasks" : view() === "board" ? "board" : null;
  // Cold surfaces stay mounted after their first open so a return never
  // repeats the first-open reads or loses the dialog's state. The route still
  // owns what is on screen; these latches only keep the surfaces loaded.
  const [settingsOpened, setSettingsOpened] = createSignal(false);
  const [searchOpened, setSearchOpened] = createSignal(false);
  createEffect(
    () => [settingsOpen(), searchOpen()] as const,
    ([open, searching]) => {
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
      setSettingsOpened(false);
      setSearchOpened(false);
    },
  );
  const manageMcpCredentials = () => openPluginsTab("added");
  // The Vault section names the page it opens in a phone's Settings head; the
  // dialog reads this while the section owns the pane.
  const [vaultHead, setVaultHead] = createSignal<VaultHead | null>(null);
  const [pluginsHead, setPluginsHead] = createSignal<SettingsSectionHead | null>(null);
  const [automationsHead, setAutomationsHead] = createSignal<SettingsSectionHead | null>(null);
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
    overlayOpen: boardInboxOpen,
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
    markAllGapped: () => {
      chatRuntime.recordHooks.markAllGapped();
      boards.detailCache.markAllGapped();
    },
    applyRecordEvent: (event) => {
      chatRuntime.recordHooks.applyRecordEvent(event);
      // A deleted or revoked Board must not hydrate from its old detail
      // snapshot on the next open.
      const revokedBoardId = revokedBoardIdForViewer(event, shellState.account?.id);
      if (revokedBoardId !== null) boards.detailCache.evict(revokedBoardId);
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
    onResumed: () => {
      invalidateEntityRefs?.();
      route.setBoardEvents((count) => count + 1);
    },
  });
  // The one Task card above whichever surface the reader is on. It owns its
  // phone history step and closes on any move to another surface or session.
  // Created once the Chat runtime exists, because the route's screen reads it.
  const taskCard = createTaskCardController({
    isMobile,
    screen: route.screen,
    noteNavigation: route.noteNavigation,
  });
  // A File preview closes with the surface beneath it, like the Task card:
  // a programmatic move to another screen drops it with its history step
  // instead of leaving it open over a released root.
  createEffect(
    () => screenKey(route.screen()),
    () => {
      if (untrack(fileOverlay) !== null) resetFileOverlay();
    },
  );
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
    groupProgress,
    groupStates,
    vendors,
    loadMutes,
    mutesLoaded,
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
    selectChat,
    setScreenOpen,
    openControlRequest,
    selectGroup,
  } = chatRuntime;

  // The Board dialogs and their lifecycle writes, shared by the roster, the
  // Boards page, the Task form, and the Chat's create-Board request.
  const boardDialogs = createBoardDialogs({
    commands,
    boards,
    setBoardEvents: route.setBoardEvents,
    refreshAttention,
    view,
    board,
    closeBoard,
    allBoards,
    isMobile,
    onInboxBack: () => triageBackHandler?.() ?? false,
    inboxSuspended: triageSuspended,
  });
  const {
    newBoardOpen,
    boardReturn,
    boardSettings,
    setBoardSettings,
    boardInfo,
    setBoardInfo,
    boardConfirm,
    setBoardConfirm,
    boardInbox,
    boardInboxFocus,
    showBoardInbox,
    clearBoardInboxFocus,
    closeBoardForm,
    boardById,
    archiveBoard,
    deleteBoard,
    refreshBoardSheet,
  } = boardDialogs;
  function clearTriageStatus(): void {
    if (triageStatusTimer !== undefined) {
      window.clearTimeout(triageStatusTimer);
      triageStatusTimer = undefined;
    }
    setTriageStatus(null);
  }
  function flashTriageStatus(message: string): void {
    clearTriageStatus();
    setTriageStatus(message);
    triageStatusTimer = window.setTimeout(() => {
      triageStatusTimer = undefined;
      setTriageStatus(null);
    }, 3_000);
  }
  // Cmd/Ctrl+J opens the deck when anything waits or a blocking Computer
  // update needs attention; otherwise it answers with a quiet status hint.
  function hasTriageWork(): boolean {
    if ((chatRuntime?.waitingRequests?.() ?? 0) > 0) return true;
    return (computerUpdates() ?? []).some((notice) =>
      computerUpdateBlocksConnection(notice.status),
    );
  }
  function openTriageFromShortcut(): void {
    if (triageSuspended()) {
      resumeTriage();
      return;
    }
    if (hasTriageWork()) {
      showBoardInbox();
      return;
    }
    flashTriageStatus(t("triage.shortcut.empty"));
  }
  function showTriageDeck(): void {
    if (triageSuspended()) {
      resumeTriage();
      return;
    }
    showBoardInbox();
  }
  function atSettingsAddress(): boolean {
    const path = location.pathname.replace(/\/+$/, "");
    return path === "/settings" || path.startsWith("/settings/");
  }
  function closeTriageCoveringOverlays(): void {
    if (searchOpen()) closeSearch();
    if (settingsOpen()) closeSettings();
    if (fileOverlay() !== null) closeFileOverlay();
  }
  function forceCloseTriageCoveringOverlays(): void {
    if (searchOpen()) closeSearch({ force: true });
    if (settingsOpen()) closeSettings({ force: true });
    if (fileOverlay() !== null) resetFileOverlay();
  }
  function triageOverlayHistorySteps(): number {
    const state = history.state as {
      nehaSettingsSubpage?: { depth?: unknown };
    } | null;
    const depth = state?.nehaSettingsSubpage?.depth;
    const subpages = depth === 1 || depth === 2 ? depth : 0;
    let steps = 0;
    if (settingsOpen() && (isMobile() || atSettingsAddress())) {
      steps += 1 + (isMobile() ? subpages : 0);
    }
    if (searchOpen() && isMobile()) steps += 1;
    if (fileOverlay() !== null && fileOverlayDialog.recorded()) steps += 1;
    return steps;
  }
  function finishTriageResumeFromOverlay(): void {
    resumingTriage = false;
    triageResumeHops = 0;
    forceCloseTriageCoveringOverlays();
    if (taskCard.state() !== null) taskCard.close();
    setTriageSuspended(false);
    if (isMobile() && !boardInbox.recorded()) showBoardInbox();
  }
  function backThroughTriageOverlay(): void {
    pendingTriageResume?.cancel();
    const steps = triageOverlayHistorySteps();
    if (steps === 0) {
      pendingTriageResume = null;
      finishTriageResumeFromOverlay();
      return;
    }
    pendingTriageResume = stepHistoryBounded(-steps, () => {
      pendingTriageResume = null;
      finishTriageResumeFromOverlay();
    });
  }
  // The return bar brings the deck back. On a phone the full-conversation
  // step sits above the deck's own history step, so stepping back restores
  // both the screen and the sheet marker; the fallback pushes a fresh step.
  function resumeTriage(): void {
    if (!triageSuspended()) return;
    // A Board Task card pushes a history entry over the deck's step and copies
    // the sheet marker from the entry beneath it, so the marker alone cannot
    // tell us we are back on the deck.
    const onTaskCardStep =
      (history.state as { nehaTaskCard?: unknown } | null)?.nehaTaskCard === true;
    const coveringOverlay = settingsOpen() || searchOpen() || fileOverlay() !== null;
    // On a phone (and a desktop /settings/... link) Settings, Search, and File
    // preview own a history step. Step back through it and let popstate close
    // the overlay before onTriagePopState restores the deck; closing them
    // synchronously would start an async history.back() under a fresh deck
    // step and land back on the overlay. Only a missing popstate falls back to
    // forcing the overlays closed here.
    if (coveringOverlay && (isMobile() || atSettingsAddress())) {
      resumingTriage = true;
      triageResumeHops = 0;
      backThroughTriageOverlay();
      return;
    }
    if (
      isMobile() &&
      triageSuspendMode() === "conversation" &&
      !coveringOverlay &&
      (!boardInbox.recorded() || onTaskCardStep)
    ) {
      resumingTriage = true;
      triageResumeHops = 0;
      pendingTriageResume?.cancel();
      pendingTriageResume = stepHistoryBackBounded(() => {
        pendingTriageResume = null;
        finishTriageResumeFromOverlay();
      });
      return;
    }
    resumingTriage = false;
    triageResumeHops = 0;
    closeTriageCoveringOverlays();
    if (taskCard.state() !== null) taskCard.close();
    setTriageSuspended(false);
    if (isMobile() && !boardInbox.recorded()) showBoardInbox();
  }
  function onTriagePopState(): void {
    if (!triageSuspended()) return;
    if (isMobile()) {
      const state = history.state as {
        nehaTaskCard?: unknown;
        nehaBoardInbox?: unknown;
      } | null;
      const onDeckStep = boardInbox.recorded() || state?.nehaBoardInbox === true;
      // A Task card or a child overlay inside the suspended conversation
      // consumed this Back; wait for the deck's own step before resuming.
      if (state?.nehaTaskCard === true) return;
      if (!onDeckStep) {
        // A manual Back inside Settings or the suspended conversation must not
        // be hijacked into resuming the deck.
        if (!resumingTriage) return;
        if (settingsOpen() || searchOpen() || fileOverlay() !== null) {
          backThroughTriageOverlay();
          return;
        }
        if (triageSuspendMode() === "conversation" && triageResumeHops < MAX_TRIAGE_RESUME_HOPS) {
          triageResumeHops += 1;
          pendingTriageResume?.cancel();
          pendingTriageResume = stepHistoryBackBounded(() => {
            pendingTriageResume = null;
            finishTriageResumeFromOverlay();
          });
          return;
        }
        finishTriageResumeFromOverlay();
        return;
      }
    }
    pendingTriageResume?.cancel();
    pendingTriageResume = null;
    finishTriageResumeFromOverlay();
  }
  function openTriageFullConversation(target: TriageConversationTarget): void {
    setTriageSuspendMode("conversation");
    setTriageSuspended(true);
    if (target.conversationKind === "board") {
      if (target.taskId) {
        const snapshot = boards.tasks().find((task) => task.task === target.taskId) ?? null;
        openTaskCard(
          {
            container: target.conversationId,
            kind: "board",
            task: target.taskId,
            thread: target.threadId ?? "",
          },
          {
            origin: "sheet",
            replaceHistory: false,
            focusMessage: target.messageId ?? null,
          },
          snapshot,
        );
      } else if (target.requestId) {
        const entry = attentionEntries().find((known) => attentionId(known) === target.requestId);
        const task =
          entry === undefined
            ? null
            : locateBoardRequestTask(entry, target.conversationId, boards.tasks());
        if (task !== null) {
          openTaskCard(
            {
              container: target.conversationId,
              kind: "board",
              task: task.task,
              thread: task.thread,
            },
            { origin: "sheet", replaceHistory: false },
            task,
          );
        } else {
          openBoardRequest(target.conversationId, target.requestId, { replace: false });
        }
      } else {
        if (target.messageId || target.threadId) {
          openBoard(target.conversationId, {
            replace: false,
            focus: {
              tab: "tasks",
              ...(target.threadId ? { task: target.threadId } : {}),
              ...(target.messageId ? { message: target.messageId } : {}),
            },
          });
        } else {
          openBoardRequest(target.conversationId, null, { replace: false });
        }
      }
      return;
    }
    if (target.conversationKind === "group" && target.threadId) {
      void openGroupThreadTarget(target.conversationId, target.threadId, {
        focus: target.requestId ?? null,
        message: target.messageId ?? null,
      });
      return;
    }
    void navigation.openConversationTarget(
      { id: target.conversationId },
      { focus: target.requestId ?? null, message: target.messageId ?? null },
    );
  }
  createEffect(
    () => boardInbox.open(),
    (open) => {
      setBoardInboxOpen(open);
      if (!open) {
        pendingTriageResume?.cancel();
        pendingTriageResume = null;
        resumingTriage = false;
        triageResumeHops = 0;
        setTriageSuspended(false);
        setTriageReturn(null);
        clearTriageStatus();
        clearBoardInboxFocus();
      }
    },
  );
  dismissUnrecordedOverlays = () => {
    boardInbox.dismiss();
    runDetails.close();
  };

  // Leaving Settings for a Chat closes the dialog and lands the history entry
  // on the Chat instead of the dialog it covered.
  function leaveSettingsForChat(chatId: string | null): void {
    leaveSettingsTo({
      chat: chatId,
      view: "chats",
      pluginsTab: pluginsTab(),
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    });
  }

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
        if (settingsOpen()) leaveSettingsForChat(chat.id);
        const existing = chatState.drafts[chat.id]?.trim() ?? "";
        const next = existing === "" ? prompt : `${existing}\n${prompt}`;
        setDraft(setChatState, chat.id, next, true);
        persistDraft(accountId, "draft", chat.id, next);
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
      summons: chatState.attentionSummons,
      taskRequests: chatState.attentionTaskRequests,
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
          if (target.thread) {
            void navigation.openGroupThreadTarget(group.id, target.thread, {
              message: target.message ?? null,
            });
            return;
          }
          void navigation.openConversationTarget(group, { message: target.message ?? null });
          return;
        }
        if (chat) {
          void navigation.openConversationTarget(chat, { message: target.message ?? null });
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
      await navigation.openConversationTarget(chat, { message: messageId ?? null });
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
      resetFileOverlay();
      taskCard.reset();
      route.reset();
    },
    resetBoards: () => {
      boardDialogs.resetBoardForm();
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
  navigation = createAppNavigation({
    commands,
    chatState,
    shellState,
    settingsState,
    route,
    chatRuntime,
    attentionEntries: () => chatRuntime.attentionEntries(),
    openBoardInbox: showBoardInbox,
    boardInboxOpen: () => boardInbox.open(),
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
    openGroupBoard,
    openBoardRequest,
  } = navigation;

  const entityNavigation = createEntityNavigation({
    boards,
    allBoards,
    chatState,
    chatRuntime,
    navigation,
    taskCard,
    view,
    setStrayPage,
    setFileOverlay: showFileOverlay,
    suspendTriage: () => {
      if (!boardInbox.open() || triageSuspended()) return;
      setTriageSuspendMode("conversation");
      setTriageSuspended(true);
    },
  });

  const entityRefStore = createEntityRefStore({
    commands: {
      command: (_name, args) => commands.command("entity_resolve", args),
    },
    chatState: () => chatState,
    boards,
    open: entityNavigation.openEntity,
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
      pushPromptPermissionAllows(devicePush, pwaPromptAttempt.attempted()) &&
      mutesLoaded() &&
      !notificationMuted({ kind: "space" }) &&
      !pwaHintDismissed() &&
      !homeConnectHint(),
  );

  function dismissPwaPushHint() {
    pwaPromptAttempt.reset();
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
            onEnableAttempt={pwaPromptAttempt.begin}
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
        resetFileOverlay();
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

  // A push aggregate deep link (`/?requests=1`) opens the waiting sheet once
  // the signed-in workspace is ready, then strips the one-shot query so a
  // reload never reopens it.
  let requestsDeepLinkRead = false;
  createTrackedEffect(() => {
    if (requestsDeepLinkRead) return;
    if (!ready() || session.offline() || hostFallback()) return;
    if (shellState.workspace !== "ready" || shellState.account === null) return;
    const params = new URLSearchParams(location.search);
    if (params.get("requests") !== "1") return;
    requestsDeepLinkRead = true;
    params.delete("requests");
    const rest = params.toString();
    history.replaceState(
      history.state,
      "",
      `${location.pathname}${rest === "" ? "" : `?${rest}`}${location.hash}`,
    );
    showTriageDeck();
  });

  onSettled(() => {
    consumePhoneConnectDeepLink(() => setPhoneConnectRequested(true));
    consumeAddComputerDeepLink(() => setAddComputerRequested(true));
    if (atConnectRoute()) setConnectPair(readConnectPair());
    setPendingDeviceCode(readDeviceRoute());
    syncEntry();
    window.addEventListener("popstate", readDeviceRouteIntoState);
    window.addEventListener("popstate", syncEntry);
    window.addEventListener("popstate", onTriagePopState);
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
    devicePush.reset();
    navigation.dispose();
    chatRuntime.dispose();
    void commands.close();
    window.removeEventListener("popstate", readDeviceRouteIntoState);
    window.removeEventListener("popstate", onTriagePopState);
    pendingTriageResume?.cancel();
    pendingTriageResume = null;
    resumingTriage = false;
    triageResumeHops = 0;
    if (triageStatusTimer !== undefined) window.clearTimeout(triageStatusTimer);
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
  // Automations are created and changed in conversation. Open the Bot's Chat
  // and leave a prompt the reader finishes; never send on their behalf or
  // replace an unfinished message.
  async function composeAutomation(bot: Bot, prefill: string): Promise<void> {
    await openBotChat(bot, {
      leaveSettingsTo: (chat) => {
        if (settingsOpen()) leaveSettingsForChat(chat.id);
        const draft = chatState.drafts[chat.id] ?? "";
        if (!draft.endsWith(prefill)) {
          const next = draft ? `${draft}\n${prefill}` : prefill;
          setDraft(setChatState, chat.id, next, true);
          persistDraft(shellState.account?.id ?? null, "draft", chat.id, next);
        }
      },
    });
    queueMicrotask(() => {
      document.querySelector<HTMLTextAreaElement>(".composer__input")?.focus();
    });
  }

  // Opens the Conversation, Thread, or Board Task an active work row names.
  // A waiting row lands on its original card; other rows land at their source
  // Message when they have no waiting target.
  function openActiveRunTarget(run: RunListItem) {
    const focus =
      run.waiting_kind !== undefined && run.waiting_kind !== null
        ? (run.waiting_target ?? null)
        : null;
    const message = focus === null ? (run.message ?? null) : null;
    const group = chatState.groups.find((known) => known.id === run.chat);
    if (group) {
      if (run.thread_id) {
        void navigation.openGroupThreadTarget(group.id, run.thread_id, { focus, message });
      } else {
        void navigation.openConversationTarget(group, { focus, message });
      }
      return;
    }
    const chat = chatState.chats.find((known) => known.id === run.chat);
    if (chat) {
      void navigation.openConversationTarget(chat, { focus, message });
      return;
    }
    const boardFocus = {
      ...(run.thread_id ? { thread: run.thread_id } : {}),
      ...(message ? { message } : {}),
      tab: "tasks" as const,
    };
    const knownBoard = allBoards().find((known) => known.board === run.chat);
    if (knownBoard) {
      openBoard(knownBoard.board, { focus: boardFocus });
      return;
    }
    void commands
      .command("board_show", { board: run.chat })
      .then((shown) => {
        if (shown && shown.standalone !== false) {
          openBoard(shown.board, { focus: boardFocus });
        }
      })
      .catch(() => {});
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
        onCreateBoard: (onFinished) => boardDialogs.openBoardForm(onFinished),
        onOpenBoardTask: openBoardTaskFromChat,
        onOpenTaskRef: navigation.openTaskRef,
        onOpenAllTasks: () => selectView("all-tasks"),
        onOpenGroupBoard: openGroupBoard,
        onOpenRun: runDetails.open,
        onInspect: runDetails.openInspect,
        onOpenActiveRun: openActiveRunTarget,
        onOpenConcurrencySettings: () => {
          requestPreferencesAnchor("concurrency");
          openSettingsLink("preferences");
        },
        onOpenPlugins: () => openPluginsTab("added"),
        onOpenModelsSettings: openModelsSettings,
        onOpenPersonalModelsSettings: openPersonalModelsSettings,
        onOpenApprovalsSettings: openApprovalsSettings,
        onOpenChannels: openChannelsSettings,
        onAutomations: () => chooseSettingsSection("automations"),
        onOpenComputers: openComputerPairing,
        onOpenComputerSettings: openComputerSettings,
        onOpenAttentionSheet: () => showTriageDeck(),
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
                      <div
                        class={`${shellClass()}${triageSuspended() ? " app--triage-return" : ""}`}
                        style={paneWidths.style()}
                      >
                        <Show when={triageStatus()}>
                          {(message) => (
                            <p class="triage-hint" data-triage-hint role="status">
                              {message()}
                            </p>
                          )}
                        </Show>
                        <Roster
                          data={{
                            bots: () => chatState.bots,
                            users: () => chatState.users,
                            chats: () => chatState.chats,
                            groups: () => chatState.groups,
                            previews: () => chatState.previews,
                            drafts: () => chatState.drafts,
                            statuses: chatStates,
                            connectionUncertain: chatRuntime.connectionUncertain,
                            progress: chatProgress,
                            groupStatuses: groupStates,
                            groupProgress: groupProgress,
                            unread: () => chatState.unread,
                            mentionUnread: () => chatState.mentionUnread,
                            relevantPreviews: () => chatState.relevantPreviews,
                            attention: attentionEntries,
                            attentionSummons: () => chatState.attentionSummons,
                            attentionTaskRequests: () => chatState.attentionTaskRequests,
                            waitingRequests: () => chatRuntime.waitingRequests(),
                            computerUpdates,
                            attentionGroups,
                            workspaceFailed: () => shellState.workspace === "failed",
                            readFailed: () => shellState.readFailed,
                            boards: () => (boardsKnown() ? boards.active() : undefined),
                            archivedBoards: () => (boardsKnown() ? boards.archived() : undefined),
                            boardSummaries,
                            computers: () => chatState.computers,
                            models: () =>
                              shellState.workspace === "ready" ? shellState.models : undefined,
                            providers: () => shellState.providers,
                            deploymentCredit: () =>
                              shellState.quotaStatus?.deployment_credit ?? null,
                            allowPersonalProviders: () =>
                              chatState.spacePolicy.allowPersonalProviders ??
                              settingsState.allowPersonalProviders,
                            canCreateBot,
                            defaultPersonalModelLabel,
                            commands: () => commands,
                            soloLocal,
                          }}
                          selection={{
                            activeChat: () =>
                              view() === "chats" || view() === "bot-overview" || view() === "bots"
                                ? chatState.activeChat
                                : null,
                            activeGroup: () =>
                              view() === "chats" || view() === "bot-overview" || view() === "bots"
                                ? chatState.activeGroup
                                : null,
                            activeBoardId: () => (view() === "board" ? board() : null),
                            searchOpen,
                          }}
                          actions={{
                            onRetryWorkspace: () => void retryWorkspace(),
                            onMarkUnread: (conversationId, unread) => {
                              if (unread) chatRuntime.setManualUnread(conversationId, true);
                              else chatRuntime.markConversationAllRead(conversationId);
                            },
                            onCreateBoard: () => boardDialogs.openBoardForm(),
                            onCreateBot: (name, computer, picture, instructions, description) =>
                              createBot(
                                name,
                                computer,
                                picture,
                                instructions,
                                description,
                                newBotModel(),
                              ),
                            onCreateFromTemplate: async (file, name, computer, plugins) => {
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
                            },
                            onTemplatePreview: (preview) => {
                              pendingNewBotTemplatePreview = preview;
                            },
                            onDetails: (bot) => void openBotDetails(bot),
                            onDelete: requestDelete,
                            onChat: (chat, waiting) => {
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
                            },
                            onGroup: (group, waiting) => {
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
                                null,
                                { recordHistory: false, overlayHistoryMode: "replace" },
                              );
                            },
                            onCreateGroup: (name, users, bots, isPublic, description) =>
                              createGroup(name, users, bots, isPublic, description),
                            onGroupSettings: (group) => setGroupSettings(group),
                            onGroupAction: (group, action) =>
                              setPendingGroupAction({ group, action }),
                            onGroupRestore: (group) => chatRuntime.archiveGroup(group, false),
                            onStart: (bot) => void openBotChat(bot),
                            onWrite: (bot) => void openBotChat(bot, { focusComposer: true }),
                            onNameBot: () => void refreshComputers(),
                            onBoard: (known) => openBoard(known.board),
                            onBoardSettings: boardDialogs.openBoardSettings,
                            onBoardInfo: boardDialogs.openBoardInfo,
                            onBoardArchive: boardDialogs.confirmBoardArchive,
                            onBoardRestore: boardDialogs.restoreBoard,
                            onBoardDelete: boardDialogs.confirmBoardDelete,
                          }}
                          nav={{
                            onSearch: () => openSearch(),
                            onOpenAttention: () => showTriageDeck(),
                            onSettings: () => openSettings(),
                            onOpenAccountSettings: () => chooseSettingsSection("account"),
                            onOpenModelsSettings: openModelsSettings,
                            onOpenPersonalModelsSettings: openPersonalModelsSettings,
                            onOpenNotifications: () => openSettingsLink("notifications"),
                            onOpenConnect: () => setPhoneConnectRequested(true),
                            onOpenRemoteAccess:
                              typeof spacePageBridge()?.spaceOpenRemoteAccess === "function"
                                ? () => void navigation.openRemoteAccess()
                                : undefined,
                            onOpenComputers: openComputerPairing,
                            onSpaceSettings: () => {
                              openSettings();
                              chooseSettingsSection("members");
                            },
                            onSignOut: () => signOut(),
                          }}
                          chrome={{
                            account,
                            lockedOutIfSignedOut,
                            mobile: isMobile,
                            collapsed: () => paneWidths.layout().rosterCollapsed,
                            onExpand: () => paneWidths.setRosterCollapsed(false),
                            homeBanner,
                            hostedSpace,
                            consoleLinks,
                            deployment,
                            updateAvailable: () => session.updateAvailable() !== null,
                            newBotRequest,
                            notifications: {
                              busy: notificationBusy,
                              muted: notificationMuted,
                              change: setNotificationMuted,
                            },
                          }}
                        />
                        <Show when={boardInbox.open()}>
                          <FaultBoundary modal onClose={() => boardInbox.close()}>
                            <Loading fallback={null}>
                              <BoardRequestsSheet
                                focusAttentionId={boardInboxFocus()}
                                entries={attentionEntries()}
                                summons={chatState.attentionSummons}
                                taskRequests={chatState.attentionTaskRequests}
                                outcomes={chatState.recentOutcomes}
                                boards={allBoards()}
                                groups={chatState.groups}
                                chats={chatState.chats}
                                attentionGroups={attentionGroups()}
                                users={chatState.users}
                                bots={chatState.bots}
                                computers={chatState.computers}
                                computerUpdates={computerUpdates()}
                                account={account()}
                                commands={commands}
                                vaultEntries={settingsState.vault}
                                attentionItems={chatState.attentionItems}
                                notificationMuted={notificationMuted}
                                tasks={boards.tasks()}
                                pageEvents={pageEvents()}
                                soloLocal={soloLocal()}
                                publicPagesEnabled={publicPagesEnabled()}
                                conversationCache={chatRuntime.conversationCache}
                                threadCache={chatRuntime.threadCache}
                                workPlans={chatRuntime.workPlans}
                                offline={offline()}
                                suspended={triageSuspended()}
                                onTriageState={(state) => setTriageReturn(state)}
                                onRegisterBack={(handler) => {
                                  triageBackHandler = handler;
                                }}
                                onOpenFullConversation={openTriageFullConversation}
                                onOpenTaskRef={navigation.openTaskRef}
                                onOpenAction={openActionTarget}
                                onOpenComputer={(computer) => {
                                  setTriageSuspendMode("conversation");
                                  setTriageSuspended(true);
                                  openComputerSettings(computer);
                                }}
                                onOpenApprovalsSettings={openApprovalsSettings}
                                onOpen={(id, request) => {
                                  const replaces = boardInbox.recorded();
                                  boardInbox.dismiss();
                                  openBoardRequest(id, request, { replace: replaces });
                                }}
                                onOpenConversation={(entry) => {
                                  const replaces = boardInbox.recorded();
                                  boardInbox.dismiss();
                                  const conversation = entry.conversation;
                                  if (conversation === null) return;
                                  const next = {
                                    chat: conversation.id,
                                    view: "chats" as const,
                                    settings: false,
                                    search: false,
                                    section: null,
                                    bot: null,
                                    board: null,
                                  };
                                  route.navigateReplacingTransient(next, {
                                    ownsStep: replaces,
                                    origin: navigation.currentOrigin(),
                                  });
                                  setView("chats");
                                  const waiting =
                                    entry.kind !== "control_request" ? attentionId(entry) : null;
                                  if ("members" in conversation) {
                                    void selectGroup(conversation, waiting, null, {
                                      recordHistory: false,
                                      overlayHistoryMode: "replace",
                                    });
                                  } else {
                                    void selectChat(conversation, waiting, null, {
                                      recordHistory: false,
                                      overlayHistoryMode: "replace",
                                    });
                                  }
                                }}
                                onOpenOutcome={(outcome) => {
                                  const replaces = boardInbox.recorded();
                                  boardInbox.dismiss();
                                  if (
                                    chatState.groups.some((group) => group.id === outcome.board)
                                  ) {
                                    void openGroupThreadTarget(outcome.board, outcome.thread, {
                                      replace: replaces,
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
                                      replaceHistory: replaces,
                                      initialTitle: outcome.title ?? undefined,
                                    },
                                    snapshot,
                                  );
                                }}
                                onChanged={() => refreshAttention()}
                                onMarkSeen={() => void digestAck()}
                                onControlRequest={async (bot, run, request, decision) => {
                                  setTriageSuspendMode("control");
                                  setTriageSuspended(true);
                                  try {
                                    await openControlRequest(bot, run, request, decision);
                                  } catch (reason) {
                                    setTriageSuspended(false);
                                    throw reason;
                                  }
                                }}
                                onClose={() => {
                                  pendingTriageResume?.cancel();
                                  pendingTriageResume = null;
                                  resumingTriage = false;
                                  triageResumeHops = 0;
                                  setTriageSuspended(false);
                                  setTriageReturn(null);
                                  boardInbox.close();
                                }}
                              />
                            </Loading>
                          </FaultBoundary>
                        </Show>
                        <Show when={!isMobile()}>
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
                          >
                            <Show when={boardSection() !== null}>
                              <Loading fallback={null}>
                                <BoardsPage
                                  section={boardSection}
                                  connectionUncertain={chatRuntime.connectionUncertain}
                                  soloLocal={soloLocal}
                                  publicPagesEnabled={publicPagesEnabled}
                                  boardId={board}
                                  focus={boardFocus()}
                                  reveal={boardReveal()}
                                  onClearBoardReveal={clearBoardReveal}
                                  account={account}
                                  commands={commands}
                                  workPlans={chatRuntime.workPlans}
                                  detailCache={boards.detailCache}
                                  storeTasks={boards.tasks}
                                  storeTasksLoaded={boards.tasksLoaded}
                                  boards={boards.active}
                                  archivedBoards={boards.archived}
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
                                  onNavigate={(next) => {
                                    if (next === "automations") {
                                      chooseSettingsSection("automations");
                                      return;
                                    }
                                    selectView(next);
                                  }}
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
                                />
                              </Loading>
                            </Show>
                            <Show when={showManage()}>
                              <Loading fallback={null}>
                                <BotPanel
                                  bot={{
                                    bot: () => chatState.pageBot,
                                    computer: () => chatState.pageComputer,
                                    computers: () => chatState.computers,
                                    rules: () => chatState.rules,
                                    memories: () => chatState.memories,
                                    users: () => chatState.pageUsers,
                                    skills: () => chatState.pageSkills,
                                    mcps: () => chatState.pageMcps,
                                    packages: () => chatState.pagePackages,
                                    computeSupported: () =>
                                      chatState.pageComputeSupported ||
                                      computerComputeSupported(settingsState.computersCapability),
                                    standing: () => chatState.standing,
                                    status: () =>
                                      chatState.activeChat?.bot === chatState.pageBot?.id
                                        ? chatStatus()
                                        : "idle",
                                    activity: () =>
                                      chatState.activeChat?.bot === chatState.pageBot?.id
                                        ? (activity() ?? null)
                                        : null,
                                    busy: () => settingsState.managing,
                                    error: () => manageErrorText(),
                                    voiceConfig: () => currentVoiceConfig(),
                                    groupIds: () => chatState.groups.map((group) => group.id),
                                    inGroup: () =>
                                      chatState.pageBot !== null &&
                                      chatState.groups.some((group) =>
                                        group.members.some(
                                          (entry) =>
                                            entry.member.kind === "bot" &&
                                            entry.member.id === chatState.pageBot?.id,
                                        ),
                                      ),
                                    vaultEvents: () => vaultEvents(),
                                  }}
                                  workspace={{
                                    account,
                                    soloLocal,
                                    mobile: isMobile,
                                    boards: () => [...boards.active(), ...boards.archived()],
                                    commands,
                                    models: () => shellState.models,
                                    providers: () => shellState.providers,
                                    deploymentCredit: () =>
                                      shellState.quotaStatus?.deployment_credit ?? null,
                                    billingUrl: () => consoleLinks()?.billing ?? null,
                                    allowPersonalProviders: () =>
                                      chatState.spacePolicy.allowPersonalProviders ??
                                      settingsState.allowPersonalProviders,
                                    vendors,
                                    publicPagesEnabled,
                                    tempChatEnabled: () =>
                                      tempChatLinksEnabled(shellState.featureFlags),
                                    templateLink: () =>
                                      chatState.pageBot === null
                                        ? null
                                        : (templateLinks.statusOf(chatState.pageBot.id) ?? null),
                                    channelsEnabled: () => channelsEnabled(shellState.featureFlags),
                                    settingsOpen,
                                    runEvents: () => chatRuntime.runEvents(),
                                    connectionUncertain: chatRuntime.connectionUncertain,
                                    current: () => {
                                      const conversation =
                                        chatState.activeGroup?.id ??
                                        chatState.activeChat?.id ??
                                        null;
                                      if (conversation === null) return null;
                                      return {
                                        chat: conversation,
                                        thread: chatState.activeGroup
                                          ? (chatRuntime.activeThreadId() ?? null)
                                          : null,
                                      };
                                    },
                                    workPlan: () => {
                                      const bot = chatState.pageBot;
                                      if (bot === null) return null;
                                      const chatId =
                                        chatState.activeChat?.bot === bot.id
                                          ? chatState.activeChat.id
                                          : (chatState.chats.find((known) => known.bot === bot.id)
                                              ?.id ?? null);
                                      if (chatId === null) return null;
                                      const summary = chatRuntime.workPlans.summaryOf(chatId, null);
                                      if (!summary) return null;
                                      const plan = chatRuntime.workPlans.planOf(chatId, null);
                                      return { summary, entries: plan?.entries ?? null };
                                    },
                                    ensureWorkPlan: async (botId) => {
                                      const store = chatRuntime.workPlans;
                                      const chatId =
                                        chatState.activeChat?.bot === botId
                                          ? chatState.activeChat.id
                                          : (chatState.chats.find((known) => known.bot === botId)
                                              ?.id ?? null);
                                      if (chatId === null) return false;
                                      if (store.planOf(chatId, null) !== null) return true;
                                      const token = store.beginRead(chatId, null);
                                      try {
                                        const opened = await commands.command("chat_open", {
                                          bot: botId,
                                        });
                                        if (opened.chat.id !== chatId) return false;
                                        store.applyRead(token, {
                                          plan: opened.work_plan ?? null,
                                          summary: opened.chat.work_plan_summary ?? null,
                                        });
                                        return store.planOf(chatId, null) !== null;
                                      } catch {
                                        return false;
                                      }
                                    },
                                  }}
                                  actions={chatRuntime}
                                  nav={{
                                    initialTab: botEntry,
                                    intent: botIntent,
                                    onIntentHandled: clearBotIntent,
                                    onClose: closeBotPanel,
                                    managePlugins: (tab) =>
                                      openPluginsTab(tab ?? "added", chatState.pageBot?.id ?? null),
                                    requestDelete,
                                    shareAsTemplate,
                                    templateLinkChanged: templateLinks.refresh,
                                    openChannels: openChannelsSettings,
                                    openModelsSettings,
                                    openPersonalModelsSettings,
                                    openComputerSettings,
                                    openAutomations: () => chooseSettingsSection("automations"),
                                    openApprovals: openApprovalsSettings,
                                    openComputers: openComputerPairing,
                                    openRun: runDetails.open,
                                    openActiveRun: openActiveRunTarget,
                                    openConcurrencySettings: () => {
                                      requestPreferencesAnchor("concurrency");
                                      openSettingsLink("preferences");
                                    },
                                  }}
                                  notifications={{
                                    muted: notificationMuted,
                                    busy: notificationBusy,
                                    change: setNotificationMuted,
                                  }}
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
                                    onClose={() => {
                                      setStrayPage(null);
                                    }}
                                  />
                                </Loading>
                              )}
                            </Show>
                            <Show when={runDetails.run()} keyed>
                              {(run) => (
                                <Show
                                  when={runDetails.inspect()}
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
                                  {(target) => (
                                    <Loading fallback={null}>
                                      <DirectRunDetailSheet
                                        run={run}
                                        target={target()}
                                        commands={commands}
                                        computers={chatState.computers}
                                        opener={runDetails.trigger()}
                                        stepBackRef={runDetails.stepBackRef}
                                        onClose={runDetails.close}
                                        onViewFullRun={runDetails.viewRunFromInspect}
                                      />
                                    </Loading>
                                  )}
                                </Show>
                              )}
                            </Show>
                          </main>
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
                                chat={settingsChat}
                                shell={settingsShell}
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
                                pluginsHead={() => pluginsHead()}
                                pluginsPanel={() => (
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
                                      vaultEntries={settingsState.vault}
                                      vaultLoading={
                                        settingsState.vaultStatus === "idle" ||
                                        settingsState.vaultStatus === "loading"
                                      }
                                      onRefreshVault={() => void refreshVault()}
                                      onOpenVaultSettings={() => chooseSettingsSection("vault")}
                                      onStartBotPrompt={(prompt) => void startBotPrompt(prompt)}
                                      onTryWithBot={(bot, prompt) =>
                                        void startBotPrompt(prompt, bot)
                                      }
                                      targetBotId={pluginsTargetBot}
                                      returnToChatBotId={pluginsReturnBot}
                                      onReturnToChat={(bot) => {
                                        const known = chatState.chats.find(
                                          (chat) => chat.bot === bot.id,
                                        );
                                        if (
                                          known &&
                                          view() === "chats" &&
                                          chatState.activeChat?.id === known.id &&
                                          chatState.activeGroup === null
                                        ) {
                                          if (settingsOpen()) leaveSettingsForChat(known.id);
                                          return;
                                        }
                                        void openBotChat(bot, {
                                          leaveSettingsTo: (chat) => {
                                            if (settingsOpen()) leaveSettingsForChat(chat.id);
                                          },
                                        });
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
                                      onHead={setPluginsHead}
                                    />
                                  </Loading>
                                )}
                                automationsHead={() => automationsHead()}
                                automationsPanel={() => (
                                  <Loading fallback={null}>
                                    <AutomationsPage
                                      open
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
                                      webhookEnabled={webhookTriggersEnabled(
                                        shellState.featureFlags,
                                      )}
                                      webhookReachability={webhookReachability()}
                                      webhookBaseOrigin={webhookBaseOrigin()}
                                      onOpenRemoteAccess={
                                        typeof spacePageBridge()?.spaceOpenRemoteAccess ===
                                        "function"
                                          ? () => void navigation.openRemoteAccess()
                                          : undefined
                                      }
                                      onCompose={(bot, prefill) =>
                                        void composeAutomation(bot, prefill)
                                      }
                                      onOpenConcurrencySettings={() => {
                                        requestPreferencesAnchor("concurrency");
                                        chooseSettingsSection("preferences");
                                      }}
                                      onOpenBot={(bot) => void openBotDetails(bot, "automations")}
                                      onBack={closeSettings}
                                      onHead={setAutomationsHead}
                                    />
                                  </Loading>
                                )}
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
                                companion={companionSettings}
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
                                  boardDialogs.resetBoardForm();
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
                                focusMessage={card.options.focusMessage ?? null}
                                threadCache={chatRuntime.threadCache}
                                workPlans={chatRuntime.workPlans}
                                connectionUncertain={chatRuntime.connectionUncertain()}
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
                                onOpenAllTasks={() => {
                                  void taskCard.closeThen(() => selectView("all-tasks"));
                                }}
                                onOpenGroupBoard={(group) => {
                                  void taskCard.closeThen(() => openGroupBoard(group));
                                }}
                                focusWait={card.options.waitFocus}
                                onOpenTaskRef={(reference, waitFocus) =>
                                  taskCard.closeThen(() =>
                                    navigation.openTaskRef(reference, waitFocus),
                                  )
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
                                commands={commands}
                                onOpenAutomations={() => {
                                  setGroupSettings(null);
                                  chooseSettingsSection("automations");
                                }}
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
                                    onOpenAutomations={() => {
                                      setBoardSettings(null);
                                      chooseSettingsSection("automations");
                                    }}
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
                      <ReconnectNotice
                        commands={commands}
                        connection={chatRuntime.connection}
                        onRetry={() => void chatRuntime.reloadAfterReconnect()}
                      />
                      <Show keyed when={fileOverlay()}>
                        {(overlay) =>
                          overlay.kind === "lightbox" ? (
                            <FileLightbox
                              id={overlay.id}
                              name={overlay.name}
                              ownHistory={false}
                              onClose={closeFileOverlay}
                            />
                          ) : (
                            <PdfPreview
                              id={overlay.id}
                              name={overlay.name}
                              document={overlay.kind === "document"}
                              onClose={closeFileOverlay}
                            />
                          )
                        }
                      </Show>
                      <Portal>
                        <Show when={triageSuspended()}>
                          <div
                            class="triage-return"
                            data-triage-return
                            data-inert-exempt
                            role="status"
                          >
                            <button
                              type="button"
                              class="triage-return__button"
                              onClick={resumeTriage}
                            >
                              <Icon name="arrow-left" size="sm" />
                              <span>
                                {triageReturn()?.currentHandled
                                  ? (triageReturn()?.remaining ?? 0) > 0
                                    ? t("triage.return.handledNext", {
                                        count: triageReturn()?.remaining ?? 0,
                                      })
                                    : t("triage.return.handledDone")
                                  : t("triage.return.resume", {
                                      count: triageReturn()?.remaining ?? 0,
                                    })}
                              </span>
                            </button>
                          </div>
                        </Show>
                      </Portal>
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
