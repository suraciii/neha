import {
  createEffect,
  createMemo,
  createSignal,
  createStore,
  createTrackedEffect,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { readCursor, refusedSession, saveCursor } from "@/app/model/connection";
import { emptyShellState, type ShellState } from "@/app/model/store";
import Boot from "@/app/ui/Boot";
import Offline from "@/app/ui/Offline";
import Roster, { type ShellView } from "@/app/ui/Roster";
import AuthView from "@/pages/auth";
import {
  APPROVAL_EXPIRY_MS,
  actionOf,
  actionStatusOf,
  adoptChatCredentials,
  answerApproval,
  approvalRequested,
  attentionId,
  BotPanel,
  CHAT_HANDOFF_MS,
  ChatPage,
  type ChatPane,
  type ChatState,
  COMPUTER_PANEL_MEDIA,
  createChatRuntime,
  EXPIRY_TICK_MS,
  emptyChatState,
  emptyMemories,
  ended,
  type FrozenChat,
  failActivity,
  forgetAttention,
  forgetRunAttention,
  holdRun,
  isRequestAnswered,
  isWaitingApproval,
  LIVE_CARD_LIMIT,
  LIVE_CHAT_LIMIT,
  LIVE_MESSAGE_LIMIT,
  liveRetained,
  markUnread,
  mergeApprovals,
  mergeFiles,
  outcomeFrom,
  outcomeOf,
  planEntriesOf,
  planProgress,
  preserveMessages,
  previewOf,
  type RunOutcome,
  type RunStep,
  rank,
  readCard,
  releaseRuns,
  rememberAttention,
  rememberRequest,
  seedRun,
  setPreview,
  setWait,
  showApproval,
  showCredential,
  stepOf,
  stopActivity,
  toolOf,
  uploadFailure,
  vaultRequested,
} from "@/pages/chat";
import { LibraryPage } from "@/pages/library";
import { SearchPage } from "@/pages/search";
import {
  emptySettingsState,
  mergeEntries,
  SettingsPage,
  type SettingsSection,
  type SettingsState,
  sameVaultBots,
} from "@/pages/settings";
import { SetupPage } from "@/pages/setup";
import { ApiError, api } from "@/shared/api/client";
import { MAX_FILE_BYTES, MAX_FILE_LABEL, mediaTypeFor } from "@/shared/api/files";
import type {
  Account,
  Approval,
  AttentionEntry,
  Bot,
  BotCreateResult,
  BotResult,
  Card,
  CatalogRefreshResult,
  CatalogStatus,
  CatalogVendor,
  Chat,
  ChatStatus,
  Computer,
  CreatedInvitation,
  Decision,
  FileSummary,
  Invitation,
  McpServer,
  MemoryList,
  Message,
  Model,
  PlanEntry,
  PlanProgress,
  PlanRead,
  Preview,
  Provider,
  RecordEvent,
  Rule,
  RunActivity,
  RunStopResult,
  RunView,
  RunWait,
  SearchKind,
  SearchResult,
  SearchResults,
  SendOutcome,
  SendResult,
  Session,
  Skill,
  TakeoverDecision,
  ThinkingLevel,
  ToolAction,
  User,
  VaultDeclineResult,
  VaultEntry,
  VaultList,
  VaultReplaceResult,
  VaultRequest,
  VaultSubmitResult,
  VaultUpdate,
  VaultUpdateResult,
} from "@/shared/api/wire";
import { Commands, ProtocolError } from "@/shared/api/ws";
import { spacePageBridge } from "@/shared/desktop";

import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  openShortcutLayer,
  type ShortcutMatch,
  shortcutFor,
} from "@/shared/lib/shortcuts";
import { watchSystemTheme } from "@/shared/lib/theme";
import { watchViewportHeight } from "@/shared/lib/viewport";

type AuthMode = "join" | "login" | "missing-invite";

// What one step of a phone's history says the screen showed. A phone shows one
// surface at a time, so its system Back walks the same steps the page's own Back
// does: out of a detail, out of a surface, out of a Chat. An entry names the
// screen rather than only that something is open, so Back and Forward both land
// on a screen instead of on a guess.
interface Screen {
  // The Chat on screen, or null when no Chat is.
  chat: string | null;
  // The surface the main area shows beside the roster.
  view: ShellView;
  // Whether the Settings dialog is open over the client.
  settings: boolean;
  // Whether the search surface is open over the client.
  search: boolean;
  // The Settings section open in the dialog, or null for its list.
  section: SettingsSection | null;
  // The Bot whose details panel is open, or null for the Chat behind it.
  bot: string | null;
}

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
  function updateSettings(patch: Partial<SettingsState>) {
    setSettingsState((draft) => {
      Object.assign(draft, patch);
    });
  }
  function updateShell(patch: Partial<ShellState>) {
    setShellState((draft) => {
      Object.assign(draft, patch);
    });
  }
  const [ready, setReady] = createSignal(false);
  const [offline, setOffline] = createSignal(false);
  const [authMode, setAuthMode] = createSignal<AuthMode>("login");
  const [authSecret, setAuthSecret] = createSignal("");
  const [isMobile, setIsMobile] = createSignal(false);
  // Whether the viewport is wide enough for the Chat's Computer panel, the
  // third column beside the roster and the conversation. Below it the panel is
  // absent and the conversation keeps the whole main area.
  const [isWide, setIsWide] = createSignal(false);
  // What the main area shows beside the roster: the Chats, a Bot's details, or
  // one of the two libraries the Plugins row reaches.
  const [view, setView] = createSignal<ShellView>("chats");
  // Whether the Settings dialog is open over the client.
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  // Whether the search surface is open over the client.
  const [searchOpen, setSearchOpen] = createSignal(false);
  // The control that opened the search surface, which takes the focus back
  // when the surface closes. A chosen result moves the User somewhere else, so
  // it clears the wish first.
  let searchReturnFocus: HTMLElement | null = null;
  // How many times the New Bot shortcut asked the roster for its form. The
  // roster owns the form's state, so the shortcut only counts requests.
  const [newBotRequest, setNewBotRequest] = createSignal(0);
  // The section the dialog shows, or null until the User chooses one. The
  // choice is remembered for the life of the page.
  const [settingsSection, setSettingsSection] = createSignal<SettingsSection | null>(null);
  // The Bot whose details panel is open, so a read that lands late can tell.
  const commands = new Commands();
  // The shell raises this counter when a record event changes a library, so
  // the library page reads the lists it already holds again.
  const [libraryEvents, setLibraryEvents] = createSignal(0);
  // The shell raises this counter every time the route opens a library view,
  // including a repeated selection, so the page reads the list it shows and
  // clears a refusal from an earlier visit. Both counters keep counting across
  // sessions: the page's effects compare against the previous value, so a new
  // page never reads on its first run.
  const [libraryOpenings, setLibraryOpenings] = createSignal(0);
  // The shell raises these when the record says the Space's people or a
  // provider's Models changed, so the settings page reads what it shows.
  const [peopleEvents, setPeopleEvents] = createSignal(0);
  const [providerEvents, setProviderEvents] = createSignal(0);
  let mediaQuery: MediaQueryList | null = null;
  let onMediaChange: ((event: MediaQueryListEvent) => void) | null = null;
  let wideQuery: MediaQueryList | null = null;
  let onWideChange: ((event: MediaQueryListEvent) => void) | null = null;
  let onPopState: (() => void) | null = null;
  let onKeydown: ((event: KeyboardEvent) => void) | null = null;
  let stopViewport: (() => void) | null = null;
  let stopTheme: (() => void) | null = null;

  // What a failed read or command says, in the User's words.
  const errorText = () => (shellState.error ? messageFor(shellState.error) : null);

  // The chat page's runtime: the shell creates it with the stores, the route
  // and the session it owns, and reaches everything the chat does through it.
  const chatRuntime = createChatRuntime({
    account: () => shellState.account,
    adoptVaultEntries: (entries) => {
      setSettingsState((draft) => {
        draft.vault = mergeEntries(entries, draft.vault);
      });
    },
    chatState: chatState,
    commands: commands,
    errorText: () => (shellState.error ? messageFor(shellState.error) : null),
    isMobile: isMobile,
    providers: () => shellState.providers,
    remember: remember,
    screenOf: screenOf,
    setChatState: setChatState,
    setLibraryEvents: setLibraryEvents,
    setPeopleEvents: setPeopleEvents,
    setProviderEvents: setProviderEvents,
    setView: setView,
    settingsOpen: settingsOpen,
    updateChat: updateChat,
    updateSettings: updateSettings,
    updateShell: updateShell,
    view: view,
  });
  const {
    activity,
    addRule,
    allowAllApprovals,
    attentionEntries,
    backToList,
    busyChat,
    canStop,
    chatProgress,
    chatStates,
    chatStatus,
    closeBotPage,
    closeChat,
    connectProvider,
    createBot,
    decideApproval,
    decideTakeover,
    declineCredential,
    dispose,
    dropGrant,
    expiredApprovals,
    finishChatRetire,
    focus,
    focusMessage,
    grantFolder,
    handleRecordEvent,
    invalidateBotReads,
    leavingChat,
    loadWorkspace,
    moveBotTo,
    openBotChat,
    openBotPanel,
    pageBotId,
    panes,
    refreshComputers,
    refreshVault,
    removeMemory,
    removeRule,
    renameBot,
    resetSession,
    resetWorkspace,
    saveBotModel,
    saveCredential,
    screenOpen,
    selectChat,
    selectPageBot,
    sendMessage,
    setFocus,
    setFocusMessage,
    setFullAccess,
    setPageBotId,
    setScreenOpen,
    setTakeoverClaim,
    shownActivity,
    startFollowing,
    stopRun,
    stoppedActivity,
    takeoverClaim,
    waitingBots,
    waitingOf,
    waitingRunOf,
  } = chatRuntime;
  onSettled(() => {
    mediaQuery = window.matchMedia("(max-width: 900px)");
    setIsMobile(mediaQuery.matches);
    onMediaChange = (event) => {
      setIsMobile(event.matches);
      // A Chat chosen while the window was wide still needs its Back entry.
      if (event.matches && chatState.activeChat) remember(screen(), true);
    };
    mediaQuery.addEventListener("change", onMediaChange);
    // The Chat's Computer panel needs a third column's room. The page renders
    // it only above the breakpoint, so the conversation keeps its full width
    // below it.
    wideQuery = window.matchMedia(COMPUTER_PANEL_MEDIA);
    setIsWide(wideQuery.matches);
    onWideChange = (event) => setIsWide(event.matches);
    wideQuery.addEventListener("change", onWideChange);
    stopViewport = watchViewportHeight();
    // A device preference change reaches the open page while System is chosen.
    stopTheme = watchSystemTheme();

    onKeydown = (event: KeyboardEvent) => {
      const press = shortcutFor(event);
      if (press === null) return;
      if (!ready() || shellState.account === null) return;
      // A surface that already answered the press owns it.
      if (event.defaultPrevented) return;
      if (press.id === "escape") {
        if (closeShortcutLayer()) event.preventDefault();
        return;
      }
      // A dialog holds the keyboard: Escape closes it, and no other shortcut
      // reaches the client behind it.
      if (searchOpen() || settingsOpen()) return;
      event.preventDefault();
      runShortcut(press);
    };
    document.addEventListener("keydown", onKeydown);

    onPopState = () => {
      if (!isMobile()) return;
      // The entry the User landed on names the screen it showed, so a Back or a
      // Forward restores that screen: out of a detail, out of a surface, out of
      // a Chat, in that order.
      void showScreen(screenOf(history.state));
    };
    window.addEventListener("popstate", onPopState);

    const secret = location.hash.replace(/^#/, "");
    if (location.pathname === "/invite") {
      // The invitation page joins a new User, so it wins over the account this
      // browser already has: opening a link never hides it behind the
      // signed-in workspace.
      setAuthSecret(secret);
      setAuthMode(secret ? "join" : "missing-invite");
      setReady(true);

      return;
    }
    setAuthMode("login");

    void boot();
  });

  onCleanup(() => {
    if (mediaQuery && onMediaChange) mediaQuery.removeEventListener("change", onMediaChange);
    if (wideQuery && onWideChange) wideQuery.removeEventListener("change", onWideChange);
    if (onPopState) window.removeEventListener("popstate", onPopState);
    if (onKeydown) document.removeEventListener("keydown", onKeydown);
    if (stopViewport) stopViewport();
    if (stopTheme) stopTheme();
    chatRuntime.dispose();
    void commands.close();
  });

  function selectView(next: ShellView) {
    remember({
      chat: chatState.activeChat?.id ?? null,
      view: next,
      settings: false,
      search: false,
      section: null,
      bot: null,
    });
    showView(next);
  }

  // Puts one view on screen. A library view reads what it lists through the
  // library page, which follows the section the route names.
  function showView(next: ShellView) {
    setView(next);
    if (next === "integrations" || next === "skills") {
      setLibraryOpenings((count) => count + 1);
    }
  }

  function isAdmin(): boolean {
    return shellState.account?.is_admin === true;
  }

  async function boot() {
    setOffline(false);
    setReady(false);
    try {
      const account = await api.me();
      await enter(account);
    } catch (reason) {
      if (reason instanceof ApiError && reason.status === 401) {
        // The Space is there and this browser is signed out.
        setReady(true);
        return;
      }
      // The installed client keeps its shell and lets the User retry; an
      // unreachable Space is not the same as a signed-out browser.
      setOffline(true);
      setReady(true);
    }
  }

  async function enter(account: Account) {
    updateShell({ account });
    setReady(true);
    void startFollowing();
    await loadWorkspace();
    if (isMobile()) await restoreScreen();
  }

  // Leaves the signed-in workspace for the sign-in screen, dropping everything
  // the page read as this account. A session the Space refused lands the page
  // here too: a refused session cannot be resumed.
  function leaveSession(): void {
    if (shellState.account === null) return;
    // The surfaces unmount with the session; their Escape registrations must
    // not outlive them.
    forgetShortcutLayers();
    chatRuntime.resetSession();
    updateChat(emptyChatState());
    updateSettings(emptySettingsState());
    updateShell(emptyShellState());
    setView("chats");
    setSettingsOpen(false);
    setSettingsSection(null);
    setPageBotId(null);
    setAuthMode("login");
    void commands.close();
  }

  // A live frame that says the session is gone leaves the workspace at once;
  // the connection stops reconnecting once it hears it.
  commands.onUnauthorized = () => leaveSession();

  // A command or subscription error that says the session is gone lands the
  // page on sign-in, whichever surface asked.
  createEffect(
    () => [settingsState.manageError, shellState.error] as const,
    ([manageError, error]) => {
      if (refusedSession(manageError) || refusedSession(error)) leaveSession();
    },
  );

  // Puts the screen the phone's history entry names on the screen, which is how
  // a reload lands where the User was: on the Chat, the surface, and what was
  // open inside it rather than on the list behind them. The restore takes no
  // step of its own — the entry the browser kept is the one the User was on —
  // so the stack keeps its length and its Back returns to the screen before.
  async function restoreScreen() {
    const shown = screenOf(history.state);
    // An entry that names a Chat the Space no longer has keeps the rest of its
    // screen, so a Back never lands on a Chat that cannot open.
    if (shown.chat !== null && !chatState.chats.some((chat) => chat.id === shown.chat)) {
      history.replaceState({ ...shown, chat: null }, "");
    }
    await showScreen(shown);
  }

  function screen(): Screen {
    return {
      chat: chatState.activeChat?.id ?? null,
      view: view(),
      settings: settingsOpen(),
      search: searchOpen(),
      section: settingsOpen() ? settingsSection() : null,
      bot: pageBotId(),
    };
  }

  // The screen one history entry names. An entry the client before this one
  // wrote names only its Chat, so it is read the same way: that Chat, on the
  // list of Chats. An entry this client did not write at all reads as the list
  // of Chats rather than as nothing.
  function screenOf(written: unknown): Screen {
    const entry = (written ?? {}) as Partial<Omit<Screen, "view">> & { nehaChat?: unknown };
    const named = typeof entry.chat === "string" ? entry.chat : entry.nehaChat;
    const view = (entry as { view?: unknown }).view;
    // A client before this dialog wrote its Settings as a surface of its own.
    // The same dialog is open over whatever the rest of the entry names.
    const settings = entry.settings === true || view === "settings";
    const search = entry.search === true;
    const bot = typeof entry.bot === "string" ? entry.bot : null;
    // The Bots view is a Bot's details panel, never a list of Bots: an entry
    // that names it without a Bot to show (another client's step, or a panel
    // whose Bot is gone) lands on the Chats the panel was opened from, so the
    // main area is never left empty.
    const surface =
      view === "bots" && bot === null
        ? "chats"
        : view === "bots" || view === "integrations" || view === "skills"
          ? view
          : "chats";
    return {
      chat: typeof named === "string" ? named : null,
      view: surface,
      settings,
      search,
      section: typeof entry.section === "string" ? (entry.section as SettingsSection) : null,
      bot,
    };
  }

  // Whether two entries name the same screen.
  function sameScreen(left: Screen, right: Screen): boolean {
    return (
      left.chat === right.chat &&
      left.view === right.view &&
      left.settings === right.settings &&
      left.search === right.search &&
      left.section === right.section &&
      left.bot === right.bot
    );
  }

  // Whether the phone's history holds the step the screen is on, so its system
  // Back can take the step the page's own Back would. A window narrowed after a
  // surface opened leaves no step for it, and the trail does the work instead.
  function onPhoneStep(): boolean {
    const entry = screenOf(history.state);
    return (entry.view === "bots" || entry.settings || entry.search) && sameScreen(entry, screen());
  }

  // Gives the phone's history one entry for the screen. A step the User takes
  // writes one; restoring a screen from an entry writes none, because the entry
  // the browser kept is already the one on the stack. Moving between Chats
  // replaces the entry rather than stacking one per Chat, because the Chats are
  // one surface. A screen the entry already names writes nothing either.
  function remember(next: Screen, force = false) {
    if (!force && !isMobile()) return;
    const entry = screenOf(history.state);
    if (sameScreen(entry, next)) return;
    // Moving between Chats replaces the entry rather than stacking one per Chat:
    // the Chats are one surface. A dialog or a details panel over the Chat is a
    // step of its own, so it pushes.
    const swapping =
      entry.view === "chats" &&
      entry.chat !== null &&
      next.view === "chats" &&
      !entry.settings &&
      !next.settings &&
      !entry.search &&
      !next.search &&
      entry.bot === null &&
      next.bot === null;
    if (swapping) history.replaceState(next, "");
    else history.pushState(next, "");
  }

  // Puts the screen a history entry names on the screen. It takes the steps the
  // User's own Back and Forward would, so a phone's system Back lands on the
  // screen it left rather than on an empty shell.
  async function showScreen(shown: Screen) {
    if (shown.bot === null) {
      if (pageBotId() !== null) {
        chatRuntime.closeBotPage();
      }
    } else if (shown.bot !== pageBotId()) {
      const bot = chatState.bots.find((known) => known.id === shown.bot);
      if (bot) await selectPageBot(bot);
    }
    setView(shown.view);
    // The Settings dialog reads what it connects from when an entry opens it,
    // the way opening the dialog does.
    setSettingsOpen(shown.settings);
    if (shown.settings) setSettingsSection(shown.section);
    // The search surface is a step of the phone's history too: Back and
    // Forward land on it the way they land on a dialog.
    setSearchOpen(shown.search);
    // The Bot details panel reads the Computers a move would offer, the way
    // opening it does.
    if (shown.view === "bots") void refreshComputers();
    if (shown.chat === null) {
      if (chatState.activeChat !== null) backToList();
    } else if (chatState.activeChat?.id !== shown.chat) {
      const chat = chatState.chats.find((known) => known.id === shown.chat);
      if (chat) await selectChat(chat);
    }
  }

  async function signOutEverywhere(): Promise<boolean> {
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

  // Changes the password, which the Space applies to every future sign-in and
  // answers with the other sessions it ended, so the Account list reads again.
  // The Chat header's name asks for the focus back once the Bot panel closes.
  // The Chat remounts as the panel leaves, so the focus is placed after the
  // render that puts the Chat back rather than while it is still gone.
  let chatNameWanted = false;

  // Opens the Settings dialog, reading what it lists before it appears. The
  // dialog remembers the section the User chose last, so reopening it lands
  // where they left it. A narrow sheet opens on its list instead: the list is
  // the way into every section, and a pane's Back expects the list behind it.
  function openSettings() {
    if (isMobile()) setSettingsSection(null);
    setSettingsOpen(true);
    // The phone's history gets the dialog, so its system Back closes it the way
    // its Close button does.
    remember({
      chat: chatState.activeChat?.id ?? null,
      view: view(),
      settings: true,
      search: false,
      section: settingsSection(),
      bot: pageBotId(),
    });
  }

  // Closes the Settings dialog and gives focus back to the account menu that
  // opened it.
  function closeSettings() {
    accountWanted = true;
    // A phone's system Back closes the dialog the same way its Close button
    // does, so the Close button asks the history for the step back rather than
    // taking one of its own: the two must land on the same screen.
    if (isMobile() && onPhoneStep()) {
      history.back();
      return;
    }
    setSettingsOpen(false);
  }

  // Opens the search surface over the client. The control that opened it takes
  // the focus back when the surface closes.
  function openSearch() {
    if (searchOpen()) return;
    searchReturnFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    // The phone's history gets the surface as a step of its own, so its system
    // Back closes it the way its Close control does.
    if (isMobile()) remember({ ...screen(), search: true });
    setSearchOpen(true);
  }

  // Closes the search surface, giving the focus back to the control that
  // opened it.
  function closeSearch() {
    if (!searchOpen()) return;
    if (isMobile() && onPhoneStep()) {
      history.back();
      return;
    }
    setSearchOpen(false);
  }

  // Opens one search result at its place. A result whose place this page cannot
  // open leaves the surface on screen rather than dropping the User nowhere.
  function openSearchResult(kind: SearchKind, result: SearchResult): boolean {
    // A Group opens when the record holds Groups; this client's record does
    // not, so nothing opens it yet.
    if (kind === "group") return false;
    if (view() === "bots") closeBotPanel();
    // A chosen result moves the User to the place it names; the surface's
    // opener no longer owns the focus once it closes.
    searchReturnFocus = null;
    if (kind === "bot") {
      const bot = chatState.bots.find((known) => known.id === result.id);
      if (bot === undefined) return false;
      void openBotChat(bot);

      return true;
    }
    const chat = chatState.chats.find((known) => known.id === result.place);
    if (chat === undefined) return false;
    // Choosing a result consumes the surface's history step: a phone's Back
    // from the opened place returns to the screen before the search rather
    // than to a search that no longer holds its words.
    if (isMobile()) {
      history.replaceState(
        { chat: chat.id, view: "chats", settings: false, search: false, section: null, bot: null },
        "",
      );
    }
    void selectChat(chat, null, result.message);

    return true;
  }

  // Runs one shortcut the keyboard layer names. Every shortcut has a visible
  // effect: the capability its name states.
  function runShortcut(press: ShortcutMatch) {
    if (press.id === "search") {
      openSearch();
      return;
    }
    if (press.id === "new-bot") {
      // A Space with no Provider creates no Bot, so it offers no such action.
      if (canCreateBot()) setNewBotRequest((count) => count + 1);
      return;
    }
    if (press.id === "roster-row") {
      const row = chatState.bots[(press.row ?? 0) - 1];
      if (row !== undefined) void openBotChat(row);
      return;
    }
    // Alt+↑ and Alt+↓ walk the Chats in the roster's order. No open Chat starts
    // the walk at the end it moves toward.
    if (press.id === "previous-chat" || press.id === "next-chat") {
      const step = press.id === "next-chat" ? 1 : -1;
      const at = chatState.bots.findIndex((bot) => bot.id === chatState.activeChat?.bot);
      const start = at === -1 ? (step === 1 ? -1 : chatState.bots.length) : at;
      const row = chatState.bots[start + step];
      if (row !== undefined) void openBotChat(row);
    }
  }

  // Chooses the section the dialog shows. The dialog is one step of the
  // phone's history, so a pane is a state of that step rather than a screen of
  // its own: choosing one rewrites the step, and the phone's Back closes the
  // sheet from any pane exactly as its Close control does.
  function chooseSettingsSection(next: SettingsSection | null) {
    setSettingsSection(next);
    // The step names the pane this choice shows rather than reading the
    // signal back: a signal write inside the press lands with the render, and
    // the history entry must agree with the pane the User chose.
    if (isMobile()) {
      history.replaceState(
        {
          chat: chatState.activeChat?.id ?? null,
          view: view(),
          settings: true,
          section: next,
          bot: pageBotId(),
        },
        "",
      );
    }
  }

  // Leaves the Bot details panel for the Chat whose header opened it, with the
  // header's name taking focus back.
  function closeBotPanel() {
    // The panel is closing, so a read it asked for belongs to a panel that is
    // gone: the count moves on, and the answer is dropped when it lands.
    chatRuntime.invalidateBotReads();
    chatNameWanted = true;
    // A phone's system Back leaves the panel the same way the panel's Back does.
    if (isMobile() && onPhoneStep()) {
      history.back();
      return;
    }
    setView("chats");
    setPageBotId(null);
    updateChat({ pageBot: null, pageComputer: null });
    updateSettings({ manageError: null });
  }

  // The Settings dialog and the Bot details panel are surfaces the Escape
  // shortcut closes. Each registers while it covers the client, so one Escape
  // closes the surface that covers the others; the surface's own close path
  // gives the focus back.
  createTrackedEffect(() => {
    if (!settingsOpen()) return;
    return openShortcutLayer({ id: "settings", close: () => closeSettings() });
  });
  createTrackedEffect(() => {
    if (view() !== "bots") return;
    return openShortcutLayer({ id: "bot-panel", close: () => closeBotPanel() });
  });

  // The Chat whose header opened the panel takes the keyboard again when the
  // panel closes. The Chat is on screen by the time this effect runs, because a
  // view change renders before its effects do.
  createTrackedEffect(() => {
    if (view() !== "chats" || !chatNameWanted) return;
    chatNameWanted = false;
    document.querySelector<HTMLElement>(".chat__name")?.focus();
  });

  // The account menu takes the keyboard likewise, after the dialog has left the
  // screen: a phone's system Back closes the dialog the same way its Close
  // control does, and both owe the same focus.
  let accountWanted = false;
  createTrackedEffect(() => {
    if (settingsOpen() || !accountWanted) return;
    accountWanted = false;
    document.querySelector<HTMLElement>(".roster__account")?.focus();
  });

  // The search surface gives the focus back to the control that opened it once
  // it has left the screen.
  createTrackedEffect(() => {
    if (searchOpen() || searchReturnFocus === null) return;
    const wanted = searchReturnFocus;
    searchReturnFocus = null;
    wanted.focus();
  });

  // What a failed management command says, in the User's words.
  const manageErrorText = () =>
    settingsState.manageError ? messageFor(settingsState.manageError) : null;
  const needsSetup = () => shellState.providers.length === 0 || chatState.chats.length === 0;
  // A Space with no Provider has no Model to work with, and the client creates
  // no Bot before one exists.
  const canCreateBot = () => shellState.providers.length > 0;
  const showChat = () =>
    chatState.activeChat !== null && !needsSetup() && chatState.bots.length > 0;
  // A Bot's details panel fills the main area once it has something to show, so
  // a narrow viewport shows one surface at a time with a Back action.
  const showManage = () => view() === "bots";
  // The Bot details panel is a surface of its own; the Chat behind it is the
  // screen it was opened from.
  // The panel is the surface while the view is the Bot's, its own read or not:
  // a phone shows it alone, loading state included.
  const showPage = () => view() === "bots";
  // The main area holds a surface of its own rather than the roster: on a narrow
  // viewport that is the one surface on screen and the roster is the one hidden.
  // Which of the two is on screen follows the view, not what is open behind it:
  // a Chat left open must not hide the surface the User just opened.
  const showDetail = () => (showManage() ? showPage() : showChat());
  // The setup view fills the main area too, so the roster is the one hidden.
  const showSetup = () => needsSetup() && !showManage();
  // The two library views the Plugins row reaches, and the account they render
  // with.
  const libraryView = () => view() === "integrations" || view() === "skills";
  // The shell's route carries the library section the page renders.
  const librarySection = (): "integrations" | "skills" | null =>
    view() === "integrations" ? "integrations" : view() === "skills" ? "skills" : null;
  // The Chat surface on screen: the conversation, and on a wide viewport its
  // Computer panel beside it. A Bot's details panel and the libraries take the
  // main area instead, so the Chat is not the surface there.
  const chatSurface = () => showChat() && !showManage() && !libraryView();
  // The shell's classes: the detail and setup surfaces main's layout gives the
  // main area, plus the library shell a narrow viewport fills with the view and
  // the Chat's own row the Computer panel joins.
  const shellClass = () => {
    const library = libraryView();
    const detail = showDetail() ? " app--detail" : "";
    const setup = showSetup() && !library ? " app--setup" : "";
    const chat = chatSurface() ? " app--chat" : "";
    return `app${detail}${setup}${library ? " app--library" : ""}${chat}`;
  };

  // The window's title names the Space it shows, with the count of the Bots that
  // wait for the User there, in the one shape the desktop shell parses. The
  // count comes from the attention list above, not a second copy of it. A Space
  // page's bridge names the User's own label; the browser client has only the
  // hostname.
  const [spaceName, setSpaceName] = createSignal<string | null>(null);
  onSettled(() => {
    const spaces = spacePageBridge();
    if (!spaces) return;
    void spaces
      .getSpaceLabel()
      .then((label) => {
        if (label !== "") setSpaceName(label);
      })
      .catch(() => {});
    // A rename reaches the title the same way a wait does.
    return spaces.onSpaceAttention((attention) => {
      if (attention.label !== undefined && attention.label !== "") {
        setSpaceName(attention.label);
      }
    });
  });
  createEffect(
    () => {
      const label = spaceName() ?? location.hostname;
      const waiting = waitingBots();
      // The title's words, read in the tracked phase so a locale change reaches
      // the window too.
      return waiting > 0
        ? t("title.space.waiting", { count: waiting, label })
        : t("title.space", { label });
    },
    (title) => {
      document.title = title;
    },
  );

  // What the Chat on screen is doing, from the merged projection of its Runs.
  // Every mark the Chat shows, and its composer, read this one word: a Run the
  // page does not follow still shows in the Chat.
  return (
    <Show when={ready()} fallback={<Boot />}>
      <Show when={!offline()} fallback={<Offline onRetry={() => void boot()} />}>
        <Show
          when={shellState.account}
          fallback={
            <AuthView
              mode={authMode()}
              secret={authSecret()}
              onAuthed={(account) => void enter(account)}
            />
          }
        >
          {(account) => (
            <div class={shellClass()}>
              <Roster
                account={account()}
                bots={chatState.bots}
                chats={chatState.chats}
                activeChat={chatState.activeChat}
                previews={chatState.previews}
                statuses={chatStates()}
                progress={chatProgress()}
                unread={chatState.unread}
                attention={attentionEntries()}
                libraryOpen={libraryView()}
                computers={chatState.computers}
                canCreateBot={canCreateBot()}
                onCreateBot={(name, computer) => createBot(name, computer)}
                onChat={(chat) => {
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
                  void selectChat(chat);
                }}
                onStart={(bot) => void openBotChat(bot)}
                onNameBot={() => void refreshComputers()}
                onSearch={() => openSearch()}
                searchOpen={searchOpen()}
                newBotRequest={newBotRequest()}
                onPlugins={() => selectView("integrations")}
                onSettings={() => openSettings()}
                onSignOut={() => signOut()}
              />
              <main class="main">
                <LibraryPage
                  commands={commands}
                  section={librarySection}
                  account={account}
                  isAdmin={isAdmin}
                  bots={() => chatState.bots}
                  setBots={(listed) => updateChat({ bots: listed })}
                  events={libraryEvents}
                  openings={libraryOpenings}
                  onNavigate={(next) => selectView(next)}
                />
                <Show when={showManage()}>
                  <BotPanel
                    account={account()}
                    bot={chatState.pageBot}
                    computer={chatState.pageComputer}
                    computers={chatState.computers}
                    models={shellState.models}
                    rules={chatState.rules}
                    memories={chatState.memories}
                    users={chatState.pageUsers}
                    skills={chatState.pageSkills}
                    mcps={chatState.pageMcps}
                    status={
                      chatState.activeChat?.bot === chatState.pageBot?.id ? chatStatus() : "idle"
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
                    onModel={(model, thinking) => saveBotModel(model, thinking)}
                    onGrantAdd={(path) => grantFolder(path)}
                    onGrantRemove={(path) => dropGrant(path)}
                    onFullAccess={(on) => setFullAccess(on)}
                    onMove={(computer) => moveBotTo(computer)}
                    onReset={() => resetWorkspace()}
                    onRuleAdd={(rule) => addRule(rule)}
                    onRuleRemove={(rule) => removeRule(rule)}
                    onMemoryRemove={(memory) => removeMemory(memory)}
                  />
                </Show>
                <ChatPage
                  account={account}
                  showManage={showManage}
                  libraryView={libraryView}
                  panes={panes}
                  leavingChat={leavingChat}
                  chat={chatState}
                  setChat={setChatState}
                  chatStatus={chatStatus}
                  canStop={canStop}
                  busyChat={busyChat}
                  activity={activity}
                  stoppedActivity={stoppedActivity}
                  shownActivity={shownActivity}
                  expiredApprovals={expiredApprovals}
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
                  setup={
                    <SetupPage
                      account={account()}
                      providers={shellState.providers}
                      models={shellState.models}
                      bots={chatState.bots}
                      busy={shellState.busy}
                      error={errorText()}
                      onProvider={(input) => void connectProvider(input)}
                      onBot={(name) => void createBot(name)}
                    />
                  }
                  sendMessage={sendMessage}
                  stopRun={stopRun}
                  decideApproval={decideApproval}
                  saveCredential={saveCredential}
                  declineCredential={declineCredential}
                  allowAllApprovals={allowAllApprovals}
                  decideTakeover={decideTakeover}
                  closeChat={closeChat}
                  openBotPanel={openBotPanel}
                  finishChatRetire={finishChatRetire}
                />
              </main>
              <SearchPage
                commands={commands}
                account={account}
                bots={() => chatState.bots}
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
                chat={{ computers: chatState.computers, bots: chatState.bots }}
                shell={{ providers: shellState.providers, models: shellState.models }}
                setComputers={(list) => updateChat({ computers: list })}
                setProvidersModels={(providers, models) => updateShell({ providers, models })}
                refreshComputers={refreshComputers}
                refreshVault={refreshVault}
                peopleEvents={peopleEvents}
                providerEvents={providerEvents}
                open={settingsOpen}
                section={settingsSection}
                mobile={isMobile}
                onSection={(next) => chooseSettingsSection(next)}
                onClose={closeSettings}
                signOut={signOut}
                signOutEverywhere={signOutEverywhere}
              />
            </div>
          )}
        </Show>
      </Show>
    </Show>
  );
}
