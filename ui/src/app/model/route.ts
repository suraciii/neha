// The route: which surface the main area shows, the Settings dialog and the
// search surface, the phone's history steps, the viewport the layout follows,
// the keyboard shortcuts, the focus each surface owes the next, and the window
// title. The shell composes it; the route reaches the chat and the session
// through lazy getters, so the composition root can create route → chat
// runtime → session in that order.
import type { Accessor } from "solid-js";
import { createEffect, createSignal, createTrackedEffect, onCleanup, onSettled } from "solid-js";
import type { ShellView } from "@/app/shell/Roster";
import type { ChatState } from "@/pages/chat";
import {
  COMPUTER_PANEL_MEDIA,
  canCreateBotWith,
  type GroupMembersRequest,
  requestGroupView,
  requestPageOpen,
} from "@/pages/chat";
import type { PluginsTab } from "@/pages/library";
import {
  effectiveSettingsSection,
  normalizeSettingsSection,
  type SettingsSection,
} from "@/pages/settings";
import type {
  AttentionEntry,
  BoardView,
  Bot,
  Chat,
  Group,
  Model,
  Provider,
  SearchKind,
  SearchResult,
} from "@/shared/api";
import { spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import type { BoardFocus, BoardFocusRequest } from "@/shared/lib/domain";
import { compareBotIds } from "@/shared/lib/domain";
import { isFeatureEnabled } from "@/shared/lib/flags";
import {
  closeShortcutLayer,
  openShortcutLayer,
  type ShortcutMatch,
  shortcutFor,
  shortcutLayerCount,
  watchSystemTheme,
  watchViewportHeight,
} from "@/shared/lib/interaction";
import {
  type BoundedHistoryBackHandle,
  type ChatOverlay,
  currentHistoryOverlay,
  dismissHistoryOverlay,
  type HistoryNavOrigin,
  readChatOverlay,
  readHistoryNavOrigin,
  resolveHistoryOrigin,
  sameChatOverlay,
  stepHistoryBackBounded,
} from "@/shared/lib/navigation";

// What one step of a phone's history says the screen showed. A phone shows one
// surface at a time, so its system Back walks the same steps the page's own Back
// does: out of a detail, out of a surface, out of a Chat. An entry names the
// screen rather than only that something is open, so Back and Forward both land
// on a screen instead of on a guess.
//
// This shape is a cross-shell contract, not only a route detail: the Android
// shell reads the same `history.state` to decide whether the system Back leaves
// the app or steps back inside it. `apps/android/.../MainActivity.java`
// (`ROOT_STATE_JS`) calls an entry "root" when it names no Chat, Bot, section,
// Settings, or Search, and its view is absent or `chats`. Add or rename a field
// here and update that script in the same change;
// `routeContract.test.ts` executes the Android script against the history this
// route actually writes, so either drift fails the client's own suite.
// Dialog overlays add `nehaDialog: true` to their step (see
// shared/lib/navigation/historyDialog.ts); the Android script reads it so a
// dialog over the Chats root still has an in-app step to return to.
export interface Screen {
  chat: string | null;
  view: ShellView;
  pluginsTab?: PluginsTab;
  settings: boolean;
  search: boolean;
  section: SettingsSection | null;
  bot: string | null;
  // The Board the main area shows when the view is the Board's. A pre-Board
  // entry names none, so it is read as no open Board rather than as an error.
  board?: string | null;
}

// The full history entry this client writes: the Screen fields plus an
// optional in-conversation overlay and the origin that led to it. Optional
// keys are omitted when empty, never written as null.
export interface AtomicHistoryState extends Screen {
  nehaOverlay?: ChatOverlay;
  nehaNavOrigin?: HistoryNavOrigin;
}

export type { ChatOverlay, HistoryNavOrigin } from "@/shared/lib/navigation";

export interface HistoryWriteOptions {
  replace?: boolean;
  keepExtras?: boolean;
}

export interface JumpOptions {
  overlay?: ChatOverlay | null;
  origin?: HistoryNavOrigin | null;
}

export interface TransientJumpOptions extends JumpOptions {
  ownsStep: boolean;
}

export interface ConversationSelectionOptions {
  recordHistory?: boolean;
  overlayHistoryMode?: "push" | "replace";
}

// The one surface of the Space page the address bar can name: a Console card's
// "Space settings" link opens this dialog at `/settings/<section>`. Every other
// screen is the Space root, which is also the entry the Android shell treats as
// the app's root (`ROOT_STATE_JS`).
const SETTINGS_ADDRESS = "/settings";

function settingsAddress(section: SettingsSection): string {
  return `${SETTINGS_ADDRESS}/${section}`;
}

// Whether the address bar names the Settings dialog.
function atSettingsAddress(): boolean {
  const path = location.pathname.replace(/\/+$/, "");
  return path === SETTINGS_ADDRESS || path.startsWith(`${SETTINGS_ADDRESS}/`);
}

// The entry a Settings link lies over: the Chat list with nothing over it. A
// phone's Back from the dialog lands here, so it must read as the app's root.
function rootScreen(): Screen {
  return {
    chat: null,
    view: "chats",
    pluginsTab: "discover",
    settings: false,
    search: false,
    section: null,
    bot: null,
    board: null,
  };
}

// What the route needs from the chat page and the shell.
export interface RouteChat {
  openBotChat(
    bot: Bot,
    options?: {
      leaveSettingsTo?: (chat: Chat) => void;
      replace?: boolean;
      recordHistory?: boolean;
    },
  ): Promise<void>;
  selectChat(
    chat: Chat,
    focus?: string | null,
    message?: string | null,
    options?: ConversationSelectionOptions,
  ): Promise<void>;
  selectGroup(
    group: Group,
    focus?: string | null,
    message?: string | null,
    options?: ConversationSelectionOptions,
  ): Promise<void>;
  selectPageBot(bot: Bot): Promise<void>;
  closeBotPage(): void;
  invalidateBotReads(): void;
  refreshComputers(): Promise<void>;
  backToList(): void;
  waitingBots(): number;
  waitingRequests?(): number;
  hasDirectUnread?: () => boolean;
  pageBotId: Accessor<string | null>;
  setPageBotId: (id: string | null) => void;
}

export interface RouteDeps {
  chat: () => RouteChat;
  chatState: ChatState;
  // Every Board the reader can see. A Page result names its Board in `place`,
  // and the Boards list is what tells a Board apart from a container that is
  // gone.
  boards: () => BoardView[];
  // The Hosted Space's directory name, or null while its read is on its way
  // and for a Local Space. The window title names the Space this browser
  // serves, so it follows this as well as the desktop shell's label.
  hostedSpaceName: () => string | null;
  shell: {
    account: { is_admin: boolean } | null;
    providers: Provider[];
    models: Model[];
  };
  // Whether the Space allows Members to configure Personal Providers.
  allowPersonalProviders: () => boolean;
  // Whether the Space is a one-person Local Deployment. A personal Local
  // Space folds its Space-level governance sections into Preferences.
  soloLocal: () => boolean;
  ready: () => boolean;
  // Evaluated feature flags and an optional view -> flag-key gate table.
  // Any view whose flag turns off unwinds back to `chats` via
  // `history.replaceState` so Android/browser history never strands the user.
  featureFlags?: () => Readonly<Record<string, boolean>>;
  viewFeatureFlags?: Readonly<Partial<Record<ShellView, string>>>;
  // Whether the initial feature-flag snapshot has completed (or been skipped
  // on an N-1 Space). Unwind effects wait for this so deep-links and reloads
  // never prematurely unwind before `feature_flags` resolves.
  flagsLoaded?: () => boolean;
  // Whether Settings currently exposes the Experimental features page (any
  // visible User or Space Lab, the Desktop companion Lab, or a failed flag
  // read offering Retry). An open `/settings/labs` or legacy
  // `/settings/space-labs` section unwinds cleanly when all retire.
  hasLabsSection?: () => boolean;
  // Dismisses global overlays that never wrote a history step of their own
  // when a wide window's Back/Forward moves the screen beneath them.
  dismissUnrecordedOverlays?: () => void;
  // Opens the waiting triage deck from Cmd/Ctrl+J, or shows a quiet status
  // hint when nothing waits.
  openTriage?: () => void;
  // Whether the triage deck is suspended behind a conversation or Task card.
  triageSuspended?: () => boolean;
}

type ChatShortcutRow = { bot: Bot; chat?: never } | { bot?: never; chat: Chat };

export function createRoute(deps: RouteDeps) {
  const { chat, chatState, shell: shellState, soloLocal, ready } = deps;
  // A Space with no Model a new Bot can run with creates no Bot, so it offers
  // no such action. The rule matches the roster's New Bot action.
  const canCreateBot = () =>
    canCreateBotWith(shellState.models, shellState.providers, deps.allowPersonalProviders());
  const openId = () => chatState.activeGroup?.id ?? chatState.activeChat?.id ?? null;

  const [isMobile, setIsMobile] = createSignal(false);
  // Whether the viewport is wide enough for the Chat's Computer panel, the
  // third column beside the roster and the conversation. Below it the panel is
  // absent and the conversation keeps the whole main area.
  const [isWide, setIsWide] = createSignal(false);
  // Advances on every route, surface, dialog, or search navigation so an
  // async target can tell that the reader has already moved elsewhere. A plain
  // counter rather than a signal so a read right after a write in the same
  // synchronous step sees the new value before any render batch flushes.
  let navigationRevisionCount = 0;
  // A bounded Back started by closeBoard/closeSettings. Any newer navigation
  // cancels it so its timeout can never rewrite the screen the reader moved to.
  let pendingRouteBack: BoundedHistoryBackHandle | null = null;
  function cancelPendingRouteBack(): void {
    pendingRouteBack?.cancel();
    pendingRouteBack = null;
  }
  function noteNavigation(): void {
    cancelPendingRouteBack();
    navigationRevisionCount += 1;
  }
  function navigationRevision(): number {
    return navigationRevisionCount;
  }
  // The shell's own Page viewer belongs to the screen the User chose it on. A
  // move to a Chat, Group, Board, Automations, Settings, or Plugins leaves it.
  function clearStrayPage(): void {
    setStrayPage(null);
  }
  // The optional overlay and origin fields of a history entry. Reading through
  // the shared validators keeps old or foreign entries clean.
  function extrasOf(written: unknown): {
    nehaOverlay?: ChatOverlay;
    nehaNavOrigin?: HistoryNavOrigin;
  } {
    if (written === null || typeof written !== "object") return {};
    const raw = written as Record<string, unknown>;
    const overlay = readChatOverlay(raw.nehaOverlay);
    const origin = readHistoryNavOrigin(raw.nehaNavOrigin);
    return {
      ...(overlay !== null ? { nehaOverlay: overlay } : {}),
      ...(origin !== null ? { nehaNavOrigin: origin } : {}),
    };
  }
  function withExtras(
    next: Screen,
    extras: {
      nehaOverlay?: ChatOverlay | null;
      nehaNavOrigin?: HistoryNavOrigin | null;
    } = {},
  ): AtomicHistoryState {
    const state: AtomicHistoryState = { ...next };
    if (extras.nehaOverlay) state.nehaOverlay = extras.nehaOverlay;
    if (extras.nehaNavOrigin) state.nehaNavOrigin = extras.nehaNavOrigin;
    return state;
  }
  function recordedExtrasFor(chat: string | null): {
    nehaOverlay?: ChatOverlay;
    nehaNavOrigin?: HistoryNavOrigin;
  } {
    if (history.state === null || typeof history.state !== "object") return {};
    if (screenOf(history.state).chat !== chat) return {};
    return extrasOf(history.state);
  }
  // Extras that belong to the same conversation as `chat`: the overlay the
  // mounted Chat shows now, or the one its current entry recorded.
  function preservedExtrasFor(chat: string | null): {
    nehaOverlay?: ChatOverlay;
    nehaNavOrigin?: HistoryNavOrigin;
  } {
    const recorded = recordedExtrasFor(chat);
    const live = currentHistoryOverlay(chat);
    const next: { nehaOverlay?: ChatOverlay; nehaNavOrigin?: HistoryNavOrigin } = {};
    if (live !== null) next.nehaOverlay = live;
    else if (recorded.nehaOverlay) next.nehaOverlay = recorded.nehaOverlay;
    if (recorded.nehaNavOrigin) next.nehaNavOrigin = recorded.nehaNavOrigin;
    return next;
  }
  function defaultChatId(): string | null {
    const primary = chatState.bots.find((bot) => bot.primary === true)?.viewer_chat;
    const found = primary ? chatState.chats.find((known) => known.id === primary) : undefined;
    return (found ?? chatState.chats[0])?.id ?? null;
  }
  // The place the reader is leaving, named for the Thread's Back label and
  // desktop return control. Search consumes its own step but keeps this origin
  // on the target step so the Thread still names where Back leads.
  function sourceOrigin(): HistoryNavOrigin {
    return resolveHistoryOrigin({
      current: screen(),
      boardName: (board) => deps.boards().find((known) => known.board === board)?.name,
      overlay: (chat) => currentHistoryOverlay(chat),
      groupName: (group) => chatState.groups.find((known) => known.id === group)?.name ?? null,
      chatName: (chatId) => {
        const chat = chatState.chats.find((known) => known.id === chatId);
        if (!chat) return null;
        const bot = chatState.bots.find((known) => known.id === chat.bot);
        return bot?.name ?? chat.bot_name ?? "";
      },
    });
  }
  // A history entry can name a Chat, Board, or Bot details panel that is gone
  // by the time Back lands on it. Clean the entry in place and return a safe
  // screen instead of stranding the reader on a dead surface.
  function sanitizeScreen(shown: Screen): {
    screen: Screen;
    replaced: boolean;
    stripExtras: boolean;
  } {
    let next = shown;
    let replaced = false;
    let stripExtras = false;
    if (
      next.chat !== null &&
      !chatState.chats.some((known) => known.id === next.chat) &&
      !chatState.groups.some((known) => known.id === next.chat)
    ) {
      next = { ...next, chat: isMobile() ? null : defaultChatId() };
      replaced = true;
      stripExtras = true;
    }
    if (next.view === "bots" && !chatState.bots.some((bot) => bot.id === next.bot)) {
      next = { ...next, view: "chats", bot: null };
      replaced = true;
    }
    if (
      next.view === "board" &&
      next.board !== null &&
      !deps.boards().some((known) => known.board === next.board)
    ) {
      next = { ...next, view: "chats", board: null };
      replaced = true;
      stripExtras = true;
    }
    return { screen: next, replaced, stripExtras };
  }
  function writeHistory(next: Screen, options: HistoryWriteOptions = {}): void {
    const extras = options.keepExtras ? preservedExtrasFor(next.chat) : {};
    const state = withExtras(next, extras);
    if (options.replace === true) history.replaceState(state, "");
    else history.pushState(state, "");
  }
  // Parallel navigation (sidebar, roster, shortcuts): the phone keeps replacing
  // between Chats, while a wide window stacks each choice so browser Back and
  // the desktop shell can walk it.
  function navigateLateral(next: Screen, options: HistoryWriteOptions = {}): void {
    noteNavigation();
    const replace = options.replace === true;
    const entry = screenOf(history.state);
    if (!replace && sameScreen(entry, next)) return;
    const swapping =
      isMobile() &&
      entry.view === "chats" &&
      entry.chat !== null &&
      next.view === "chats" &&
      !entry.settings &&
      !next.settings &&
      !entry.search &&
      !next.search &&
      entry.bot === null &&
      next.bot === null;
    const fromNewBot =
      history.state?.nehaNewBotForm === true &&
      ((next.view === "chats" && next.chat !== null) || next.settings);
    writeHistory(next, {
      replace: replace || swapping || fromNewBot,
      keepExtras: options.keepExtras === true,
    });
  }
  // Before a contextual jump, make sure the current entry names the screen
  // and overlay the reader is actually on. A wide-window Page or Thread never
  // wrote its own step, so it is anchored here before the target is pushed.
  function anchorCurrentStep(): void {
    const current = screenOf(history.state);
    // A wide window's Search and Settings are not history steps of their own;
    // anchoring the screen beneath a contextual jump must not record them as
    // if Back should reopen a closed transient surface.
    const currentScreen: Screen = {
      ...screen(),
      search: current.search,
      settings: current.settings,
      section: current.settings ? (screen().section ?? null) : null,
    };
    const same = sameScreen(current, currentScreen);
    const sameChat = current.chat === currentScreen.chat;
    const recorded =
      history.state !== null && typeof history.state === "object" ? extrasOf(history.state) : {};
    const recordedOverlay = sameChat ? (recorded.nehaOverlay ?? null) : null;
    const live = currentScreen.view === "chats" ? currentHistoryOverlay(currentScreen.chat) : null;
    const overlay = live ?? recordedOverlay;
    if (
      history.state !== null &&
      same &&
      sameChat &&
      sameChatOverlay(recordedOverlay, live ?? recordedOverlay)
    ) {
      return;
    }
    const origin = same && sameChat ? recorded.nehaNavOrigin : undefined;
    // A wide window's docked Page never wrote a step of its own. Give it one
    // before the jump, so Back first restores the Page and then the Chat.
    if (
      history.state !== null &&
      same &&
      sameChat &&
      live !== null &&
      !sameChatOverlay(recordedOverlay, live)
    ) {
      history.pushState(
        withExtras(currentScreen, { nehaOverlay: live, nehaNavOrigin: origin ?? null }),
        "",
      );
      return;
    }
    history.replaceState(
      withExtras(currentScreen, { nehaOverlay: overlay, nehaNavOrigin: origin ?? null }),
      "",
    );
  }
  function pushJump(next: Screen, options: JumpOptions = {}): void {
    const overlay = options.overlay ?? null;
    const current = screenOf(history.state);
    const currentExtras = extrasOf(history.state);
    if (sameScreen(current, next) && sameChatOverlay(currentExtras.nehaOverlay ?? null, overlay)) {
      return;
    }
    history.pushState(
      withExtras(next, {
        nehaOverlay: overlay,
        nehaNavOrigin: options.origin ?? null,
      }),
      "",
    );
  }
  // Contextual jump (entity link, task card, notification): one atomic step on
  // every viewport, never replacing the source the reader came from.
  function navigateJump(next: Screen, options: JumpOptions = {}): void {
    noteNavigation();
    clearStrayPage();
    anchorCurrentStep();
    pushJump(next, options);
    dismissOverlayAfterJump(next, options);
  }
  // A contextual jump into a Chat with no overlay leaves any overlay the Chat
  // was showing behind. The new history step is bare, so the live overlay must
  // close with it instead of outliving the step it belonged to.
  function dismissOverlayAfterJump(next: Screen, options: JumpOptions): void {
    if (
      !options.overlay &&
      next.view === "chats" &&
      !next.settings &&
      !next.search &&
      next.chat !== null
    ) {
      dismissHistoryOverlay(next.chat);
    }
  }
  // Consuming jump (Search, waiting sheet): replace the transient surface's
  // step only when it actually owns the current entry; a wide window's
  // unrecorded overlay pushes over the source instead of erasing it.
  function navigateReplacingTransient(next: Screen, options: TransientJumpOptions): void {
    noteNavigation();
    clearStrayPage();
    if (options.ownsStep) {
      history.replaceState(
        withExtras(next, {
          nehaOverlay: options.overlay ?? null,
          nehaNavOrigin: options.origin ?? null,
        }),
        "",
      );
      dismissOverlayAfterJump(next, options);
      return;
    }
    anchorCurrentStep();
    pushJump(next, options);
    dismissOverlayAfterJump(next, options);
  }
  function replaceHistoryPreservingExtras(next: Screen): void {
    history.replaceState(withExtras(next, preservedExtrasFor(next.chat)), "");
  }
  // Steps history back and runs the local fallback only when no popstate
  // arrives (a restored tab at the start of its history can step nowhere).
  // The shared bounded handle is canceled by any newer navigation or unmount.
  function backWithFallback(fallback: () => void): void {
    cancelPendingRouteBack();
    pendingRouteBack = stepHistoryBackBounded(() => {
      pendingRouteBack = null;
      fallback();
    });
  }
  // What the main area shows beside the roster: Chats, a Bot's details, a
  // Board, or All Tasks.
  const [view, setView] = createSignal<ShellView>("chats");
  // The surface a Board was opened from, so its Back returns there instead of
  // always landing on Chats.
  let boardReturnView: ShellView = "chats";
  // The Board the Board view shows. It is set when a Board opens, restored from
  // the phone's history entry, and cleared by any other surface.
  const [board, setBoard] = createSignal<string | null>(null);
  const [pluginsTab, setPluginsTab] = createSignal<PluginsTab>("discover");
  const [pluginsTargetBot, setPluginsTargetBot] = createSignal<string | null>(null);
  const [pluginsReturnBot, setPluginsReturnBot] = createSignal<string | null>(null);
  // Whether the Settings dialog is open over the client.
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  // Whether the search surface is open over the client.
  const [searchOpen, setSearchOpen] = createSignal(false);
  // A Page whose own Chat, Group, and Board are gone: the shell's own viewer
  // shows it over the main area. Navigation clears it, so it never stays over
  // the surface the User moves to next.
  const [strayPage, setStrayPage] = createSignal<string | null>(null);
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
  // The shell raises this counter when a record event changes a library, so
  // the library page reads the lists it already holds again.
  const [libraryEvents, setLibraryEvents] = createSignal(0);
  // The shell raises this counter every time the route opens the Plugins
  // settings section, including a repeated selection, so the page reads the
  // list it shows and clears a refusal from an earlier visit. Both counters
  // keep counting across sessions: the page's effects compare against the
  // previous value, so a new page never reads on its first run.
  const [libraryOpenings, setLibraryOpenings] = createSignal(0);
  // Task and Board reads follow the record, and a repeated roster selection
  // asks the open surface to read again.
  const [taskEvents, setTaskEvents] = createSignal(0);
  // Board lists and an open Board follow Board events; a Task event alone does
  // not re-read every Board list. A Board's Messages and Files move a second
  // counter, so the open Thread re-reads without re-reading every Board list.
  const [boardEvents, setBoardEvents] = createSignal(0);
  const [boardContentEvents, setBoardContentEvents] = createSignal(0);
  const [boardOpenings, setBoardOpenings] = createSignal(0);
  // The place one Search result names inside the Board it opened.
  const [boardFocus, setBoardFocus] = createSignal<BoardFocusRequest | null>(null);
  let boardFocusRequests = 0;
  // A Task the reader asked to see in its Board after closing a Task card.
  // BoardView locates and focuses that card once the Board's Tasks are in.
  const [boardReveal, setBoardReveal] = createSignal<{
    board: string;
    task: string;
    request: number;
  } | null>(null);
  let boardRevealRequests = 0;
  const [threadRequest, setThreadRequest] = createSignal<{
    group: string;
    thread: string;
    request: number;
    waitFocus?: { id: string; kind: AttentionEntry["kind"] };
  } | null>(null);
  let threadRequests = 0;
  // A request from another surface to open one Group's Members sheet, even
  // when that Group is already the active chat.
  const [groupMembersRequest, setGroupMembersRequest] = createSignal<GroupMembersRequest | null>(
    null,
  );
  let groupMembersRequests = 0;
  // The shell raises these when the record says a Computer's settings, a
  // rule, or another client's settings change, so the open Settings page reads
  // what it shows.
  const [computerEvents, setComputerEvents] = createSignal(0);
  const [ruleEvents, setRuleEvents] = createSignal(0);
  let mediaQuery: MediaQueryList | null = null;
  let onMediaChange: ((event: MediaQueryListEvent) => void) | null = null;
  let wideQuery: MediaQueryList | null = null;
  let onWideChange: ((event: MediaQueryListEvent) => void) | null = null;
  let onPopState: (() => void) | null = null;
  let onKeydown: ((event: KeyboardEvent) => void) | null = null;
  let stopViewport: (() => void) | null = null;
  let stopTheme: (() => void) | null = null;

  function selectView(next: ShellView) {
    noteNavigation();
    clearStrayPage();
    setPluginsTargetBot(null);
    setPluginsReturnBot(null);
    // Every shell surface but the Board's own view leaves the open Board.
    if (next !== "board") {
      setBoard(null);
      setBoardReveal(null);
    }
    remember({
      chat: openId(),
      view: next,
      pluginsTab: pluginsTab(),
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: next === "board" ? board() : null,
    });
    showView(next);
  }

  // Opens one Board as its own container. The route records the step so a
  // phone's Back returns to the list it came from, and a reload lands on the
  // same Board rather than on the Chat list.
  function openBoard(
    id: string,
    options: {
      replace?: boolean;
      focus?: BoardFocus | null;
      jump?: boolean;
    } = {},
  ) {
    noteNavigation();
    const source = view();
    if (source !== "board") {
      boardReturnView = source === "all-tasks" ? "all-tasks" : "chats";
    }
    const next: Screen = {
      chat: openId(),
      view: "board",
      pluginsTab: pluginsTab(),
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: id,
    };
    // A contextual jump anchors the docked Page or Thread the reader leaves
    // before any signal changes, so Back restores that surface.
    const jump = options.replace !== true && options.jump === true;
    if (jump) navigateJump(next);
    if (chat().pageBotId() !== null) chat().closeBotPage();
    setBoard(id);
    setBoardReveal(null);
    if (options.focus === undefined || options.focus === null) {
      setBoardFocus(null);
    } else {
      boardFocusRequests += 1;
      setBoardFocus({ ...options.focus, request: boardFocusRequests });
    }
    // A search result takes Search's step instead of stacking one over it, so
    // Back never reopens a blank search. The caller only asks for a replace
    // when the transient surface actually owns the current entry.
    if (options.replace === true) writeHistory(next, { replace: true });
    else if (!jump) remember(next);
    showView("board");
  }

  // Leaves the Board for the view it was opened from; a phone steps back
  // through the history entry that opened it.
  function closeBoard() {
    noteNavigation();
    if (onPhoneStep()) {
      backWithFallback(() => {
        setBoard(null);
        setBoardReveal(null);
        setBoardFocus(null);
        const next: Screen = {
          ...screen(),
          view: boardReturnView,
          settings: false,
          search: false,
          section: null,
          bot: null,
          board: null,
        };
        writeHistory(next, { replace: true });
        showView(boardReturnView);
      });
      return;
    }
    setBoard(null);
    setBoardReveal(null);
    setBoardFocus(null);
    selectView(boardReturnView);
  }

  // BoardView consumes a focus request it has applied, so a later remount
  // never reopens the sheet the request asked for.
  function clearBoardFocus() {
    setBoardFocus(null);
  }

  // Asks the open Board to locate and focus one Task's card, after a Task card
  // closed for its source jump. The request is consumed once BoardView applied
  // it, so a later Board remount never replays it.
  function requestBoardReveal(boardId: string, task: string) {
    boardRevealRequests += 1;
    setBoardReveal({ board: boardId, task, request: boardRevealRequests });
  }

  function clearBoardReveal() {
    setBoardReveal(null);
  }

  // The Bot panel's quiet management link or an in-chat Action Card lands on
  // Added (or Discover when requested) and remembers the Bot that opened it so
  // a newly installed capability can auto-enable for that Bot and optionally
  // return directly to its Chat.
  function openPluginsTab(
    next: PluginsTab,
    targetBot?: string | null,
    options?: { returnToChat?: boolean },
  ) {
    noteNavigation();
    setPluginsTab(next);
    setPluginsTargetBot(targetBot ?? null);
    setPluginsReturnBot(options?.returnToChat === true && targetBot ? targetBot : null);
    showSettingsSection("plugins");
  }

  // Puts one view on screen.
  function showView(next: ShellView) {
    noteNavigation();
    clearStrayPage();
    setView(next);
    if (next === "all-tasks" || next === "board") {
      setBoardOpenings((count) => count + 1);
    }
  }

  function isAdmin(): boolean {
    return shellState.account?.is_admin === true;
  }

  // New Bot owns one transient step, including its picture and template pages.
  // Its draft lives only in the mounted form. On reload, or Forward after the
  // form unmounted, restore the underlying screen without a phantom dialog
  // that would keep Android from recognizing the Chats root.
  function restoredScreen(): AtomicHistoryState {
    const entry = screenOf(history.state);
    const extras = extrasOf(history.state);
    if (history.state?.nehaNewBotForm === true) {
      const next = withExtras(entry, extras);
      history.replaceState(next, "");
      return next;
    }
    return withExtras(entry, extras);
  }

  // Puts the screen the phone's history entry names on the screen, which is how
  // a reload lands where the User was: on the Chat, the surface, and what was
  // open inside it rather than on the list behind them. The restore takes no
  // step of its own — the entry the browser kept is the one the User was on —
  // so the stack keeps its length and its Back returns to the screen before.
  async function restoreScreen() {
    let shown = restoredScreen();
    const checked = sanitizeScreen(shown);
    if (checked.replaced) {
      const extras = checked.stripExtras ? {} : extrasOf(history.state);
      shown = withExtras(checked.screen, extras);
      history.replaceState(shown, "");
    }
    await showScreen(shown);
  }

  function screen(): Screen {
    return {
      chat: openId(),
      view: view(),
      pluginsTab: pluginsTab(),
      settings: settingsOpen(),
      search: searchOpen(),
      section: settingsOpen() ? settingsSection() : null,
      bot: chat().pageBotId(),
      board: board(),
    };
  }

  // The screen one history entry names. An entry this client did not write at
  // all reads as the list of Chats rather than as nothing.
  function screenOf(written: unknown): Screen {
    const entry = (written ?? {}) as Partial<Omit<Screen, "view">>;
    const named = typeof entry.chat === "string" ? entry.chat : null;
    const view = (entry as { view?: unknown }).view;
    // A client before this dialog wrote its Settings as a surface of its own.
    // The same dialog is open over whatever the rest of the entry names.
    // Restore an older standalone Vault step inside Personal settings.
    const legacyVault = view === "vault" && !entry.settings;
    // Integrations and Skills were the two older library views. Both now open
    // Plugins inside Settings; a Skills bookmark keeps its meaning by opening
    // Added, where custom Skills live. The old Automations view opens its
    // Settings section the same way.
    const legacyPlugins = view === "plugins" || view === "integrations" || view === "skills";
    const legacyAutomations = view === "automations";
    const settings =
      entry.settings === true ||
      view === "settings" ||
      legacyVault ||
      legacyPlugins ||
      legacyAutomations;
    const search = entry.search === true;
    const bot = typeof entry.bot === "string" ? entry.bot : null;
    const board = typeof entry.board === "string" ? entry.board : null;
    // The Bots view is a Bot's details panel, never a list of Bots: an entry
    // that names it without a Bot to show (another client's step, or a panel
    // whose Bot is gone) lands on the Chats the panel was opened from, so the
    // main area is never left empty.
    // Plugins, Automations, and Boards were once shell views of their own.
    // Settings now carries Plugins and Automations, and a retired Board view
    // or directory falls back to Chats instead of an empty surface.
    const namedSurface: ShellView =
      view === "bots" && bot === null
        ? "chats"
        : view === "bots" || view === "all-tasks" || view === "board" || view === "bot-overview"
          ? view
          : "chats";
    // A Board view names the Board it shows; an entry with no Board id falls
    // back to Chats rather than an empty container.
    const surface: ShellView =
      view === "bot-overview" && typeof named === "string"
        ? "bot-overview"
        : namedSurface === "board" && board === null
          ? "chats"
          : namedSurface;
    const pluginsTab =
      entry.pluginsTab === "discover" || entry.pluginsTab === "added"
        ? entry.pluginsTab
        : view === "skills"
          ? "added"
          : "discover";
    return {
      chat: typeof named === "string" ? named : null,
      view: surface,
      pluginsTab,
      settings,
      search,
      section: legacyVault
        ? "vault"
        : legacyPlugins
          ? "plugins"
          : legacyAutomations
            ? "automations"
            : normalizeSettingsSection(entry.section),
      bot,
      board: surface === "board" ? board : null,
    };
  }

  // Whether two entries name the same screen.
  function sameScreen(left: Screen, right: Screen): boolean {
    return (
      left.chat === right.chat &&
      left.view === right.view &&
      (left.pluginsTab ?? "discover") === (right.pluginsTab ?? "discover") &&
      left.settings === right.settings &&
      left.search === right.search &&
      left.section === right.section &&
      left.bot === right.bot &&
      (left.board ?? null) === (right.board ?? null)
    );
  }

  // Whether the phone's history holds the step the screen is on, so its system
  // Back can take the step the page's own Back would. A window narrowed after a
  // surface opened leaves no step for it, and the trail does the work instead.
  function onPhoneStep(): boolean {
    const entry = screenOf(history.state);
    return (
      (entry.view === "bots" ||
        entry.view === "bot-overview" ||
        entry.view === "all-tasks" ||
        (entry.view === "board" && entry.board !== null) ||
        entry.settings ||
        entry.search) &&
      sameScreen(entry, screen())
    );
  }

  // Gives the phone's history one entry for the screen. A step the User takes
  // writes one; restoring a screen from an entry writes none, because the entry
  // the browser kept is already the one on the stack. Moving between Chats
  // replaces the entry rather than stacking one per Chat, because the Chats are
  // one surface. A screen the entry already names writes nothing either.
  function remember(next: Screen, _force = false, replace = false) {
    navigateLateral(next, { replace });
  }

  // Puts the screen a history entry names on the screen. It takes the steps the
  // User's own Back and Forward would, so a phone's system Back lands on the
  // screen it left rather than on an empty shell.
  async function showScreen(shown: Screen) {
    noteNavigation();
    const checked = sanitizeScreen(shown);
    if (checked.replaced) {
      const extras = checked.stripExtras ? {} : extrasOf(history.state);
      history.replaceState(withExtras(checked.screen, extras), "");
    }
    shown = checked.screen;
    clearStrayPage();
    if (shown.bot === null) {
      if (chat().pageBotId() !== null) {
        chat().closeBotPage();
      }
    } else if (shown.bot !== chat().pageBotId()) {
      const bot = chatState.bots.find((known) => known.id === shown.bot);
      if (bot) await chat().selectPageBot(bot);
    }
    setView(shown.view);
    // A restored history step names no Search place; an old focus must not
    // reopen a Thread the reader already left.
    setBoardFocus(null);
    setBoardReveal(null);
    setBoard(shown.view === "board" ? (shown.board ?? null) : null);
    setPluginsTab(shown.pluginsTab ?? "discover");
    setPluginsTargetBot(null);
    setPluginsReturnBot(null);
    // The Settings dialog reads what it connects from when an entry opens it,
    // the way opening the dialog does.
    setSettingsOpen(shown.settings);
    if (shown.settings) setSettingsSection(shown.section);
    // The search surface is a step of the phone's history too: Back and
    // Forward land on it the way they land on a dialog.
    setSearchOpen(shown.search);
    // The Bot details panel reads the Computers a move would offer, the way
    // opening it does.
    if (shown.view === "bots") void chat().refreshComputers();
    if (shown.chat === null) {
      if (openId() !== null) chat().backToList();
    } else if (openId() !== shown.chat) {
      const found = chatState.chats.find((known) => known.id === shown.chat);
      if (found) await chat().selectChat(found, null, null, { recordHistory: false });
      else {
        const group = chatState.groups.find((known) => known.id === shown.chat);
        if (group) await chat().selectGroup(group, null, null, { recordHistory: false });
      }
    }
  }

  let returnFocus: "title" | "settings" | "composer" | null = null;
  let returnToOverview = false;

  // The shell's reset after a session ends: the Chats view and nothing over it.
  function reset(): void {
    noteNavigation();
    clearStrayPage();
    returnFocus = null;
    returnToOverview = false;
    boardReturnView = "chats";
    setView("chats");
    setBoard(null);
    setBoardReveal(null);
    setBoardFocus(null);
    setPluginsTab("discover");
    setPluginsTargetBot(null);
    setPluginsReturnBot(null);
    setSettingsOpen(false);
    setSettingsSection(null);
    setGroupMembersRequest(null);
    chat().setPageBotId(null);
  }

  function openSettings() {
    noteNavigation();
    clearStrayPage();
    if (isMobile()) {
      setSettingsSection(null);
    }
    setSettingsOpen(true);
    // The phone's history gets the dialog, so its system Back closes it the way
    // its Close button does.
    if (isMobile()) {
      navigateLateral(
        {
          chat: openId(),
          view: view(),
          pluginsTab: pluginsTab(),
          settings: true,
          search: false,
          section: settingsSection(),
          bot: chat().pageBotId(),
          board: board(),
        },
        { keepExtras: true },
      );
    }
  }

  // Opens Settings from the address bar, which is how a Console card's "Space
  // settings" link lands. The dialog is a step over the Space root, so the
  // entry the page loaded becomes that root and the dialog becomes its own
  // entry. `remember()` writes steps only on a phone, and a wide window needs
  // the step too for its Back to return to the root.
  function openSettingsLink(section: SettingsSection): void {
    noteNavigation();
    const effective = effectiveSettingsSection(section, soloLocal()) ?? section;
    if (effective === "plugins") {
      setPluginsTab("discover");
      setPluginsTargetBot(null);
      setPluginsReturnBot(null);
    }
    history.replaceState(withExtras(rootScreen()), "", "/");
    openSettings();
    chooseSettingsSection(effective);
    // The entry names the pane explicitly rather than reading the signals back:
    // a signal write lands with the render, and the history entry must agree
    // with the dialog the link opens, not with the frame before it.
    const opened: AtomicHistoryState = withExtras({
      ...rootScreen(),
      settings: true,
      section: effective,
    });
    // The phone's openSettings wrote the dialog's step; a wide window writes
    // none, so it pushes here. Both then name the pane the link asked for.
    if (isMobile()) history.replaceState(opened, "", settingsAddress(effective));
    else history.pushState(opened, "", settingsAddress(effective));
  }

  // The section a Settings address names. A personal Local Space has no Space
  // governance pages: its bare `/settings` address and every folded section
  // resolve to Preferences. Elsewhere `/settings` alone opens Members (the
  // retired General pane's successor) and a segment this build does not know
  // falls back to it too; the dialog narrows further to the first pane this
  // User may read.
  function settingsSectionAtAddress(): SettingsSection | null {
    if (!atSettingsAddress()) return null;
    const path = location.pathname.replace(/\/+$/, "");
    const segment = path.slice(SETTINGS_ADDRESS.length + 1);
    const solo = soloLocal();
    const fallback: SettingsSection = solo ? "preferences" : "members";
    const named = segment === "" ? fallback : (normalizeSettingsSection(segment) ?? fallback);
    return effectiveSettingsSection(named, solo) ?? fallback;
  }

  // A section the open Settings dialog effectively shows whenever the posture
  // changes under it (a live Member change can shrink a shared Local Space back
  // to a personal one, or the last Space Lab can disappear). The URL follows in
  // place, replacing the current entry rather than pushing a new step.
  createEffect(
    () => {
      if (!settingsOpen()) return null;
      const chosen = settingsSection();
      if (chosen === null) return null;
      let effective = effectiveSettingsSection(chosen, soloLocal());
      if (
        (effective === "labs" || effective === "space-labs") &&
        deps.hasLabsSection &&
        !deps.hasLabsSection()
      ) {
        if (deps.flagsLoaded && !deps.flagsLoaded()) return null;
        effective = "preferences";
      }
      if (effective === null || effective === chosen) return null;
      return { effective, current: screen(), mobile: isMobile() };
    },
    (pending) => {
      if (pending === null) return;
      const { effective, current, mobile } = pending;
      setSettingsSection(effective);
      const next: Screen = { ...current, section: effective };
      const state = withExtras(next, preservedExtrasFor(next.chat));
      if (atSettingsAddress()) history.replaceState(state, "", settingsAddress(effective));
      else if (mobile) history.replaceState(state, "");
    },
  );

  // If the active main view is gated by a feature flag that turns off live,
  // unwind in place back to Chats via `history.replaceState` so browser Back
  // and Android `ROOT_STATE_JS` never land on a hidden surface. Never alter
  // the URL here: when Settings is open at `/settings/<section>`, only
  // `closeSettings()` / `leaveSettingsTo()` owns returning the URL to `/`.
  createEffect(
    () => {
      const gates = deps.viewFeatureFlags;
      const flags = deps.featureFlags?.();
      if (!gates || !flags) return null;
      if (deps.flagsLoaded && !deps.flagsLoaded()) return null;
      const currentView = view();
      const gateKey = gates[currentView];
      if (!gateKey || isFeatureEnabled(flags, gateKey)) return null;
      return { current: screen() };
    },
    (pending) => {
      if (pending === null) return;
      noteNavigation();
      clearStrayPage();
      setView("chats");
      setBoard(null);
      setBoardReveal(null);
      setBoardFocus(null);
      const next: Screen = {
        ...pending.current,
        view: "chats",
        board: null,
        bot: null,
      };
      history.replaceState(next, "");
    },
  );

  // A Task chosen outside its Group first opens the Group, then asks the
  // mounted ChatView to open the same ThreadView every other surface uses.
  function openGroupThread(
    group: string,
    thread: string,
    waitFocus?: { id: string; kind: AttentionEntry["kind"] },
  ) {
    noteNavigation();
    clearStrayPage();
    setThreadRequest({
      group,
      thread,
      request: ++threadRequests,
      ...(waitFocus ? { waitFocus } : {}),
    });
  }

  function clearThreadRequest() {
    setThreadRequest(null);
  }

  function openGroupMembersRequest(group: string) {
    setGroupMembersRequest({ group, request: ++groupMembersRequests });
  }

  function clearGroupMembersRequest() {
    setGroupMembersRequest(null);
  }

  // Closes the Settings dialog and gives focus back to the account menu that
  // opened it.
  function closeSettings(options: { force?: boolean } = {}) {
    noteNavigation();
    accountWanted = true;
    if (options.force === true) {
      finishCloseSettings();
      return;
    }
    // The system Back closes the dialog the same way its Close button does,
    // so the Close button asks the history for the step back rather than
    // taking one of its own: the two must land on the same screen. When the
    // dialog owns no recorded step, write the valid screen beneath it in place
    // instead of clearing the entry, so the Back stack stays anchored.
    if ((isMobile() || atSettingsAddress()) && onPhoneStep()) {
      backWithFallback(finishCloseSettings);
      return;
    }
    finishCloseSettings();
  }

  function finishCloseSettings() {
    setSettingsOpen(false);
    setPluginsTargetBot(null);
    setPluginsReturnBot(null);
    // A dialog opened straight from a Settings address owns that address: put
    // the Space root back, so a reload does not reopen the dialog.
    const next: Screen = { ...screen(), settings: false, section: null };
    const atAddress = atSettingsAddress();
    if (atAddress || screenOf(history.state).settings) {
      history.replaceState(
        withExtras(next, preservedExtrasFor(next.chat)),
        "",
        atAddress ? "/" : "",
      );
    }
  }

  // A close path that walks the phone's history itself still owes the account
  // menu the keyboard when Settings leaves the screen; only the wish is set
  // here, the caller owns the history step.
  function requestAccountFocus(): void {
    accountWanted = true;
  }

  // Leaves Settings for a screen without leaving a step the phone's pending
  // Back would undo: the Settings entry becomes the target entry.
  function leaveSettingsTo(next: Screen): void {
    noteNavigation();
    clearStrayPage();
    accountWanted = true;
    const onStep = onPhoneStep();
    // A dialog opened from a Settings address leaves that address for the
    // screen it opens: the address bar names the Space root from then on, so
    // Back never reopens the dialog.
    const fromSettingsAddress = atSettingsAddress();
    setSettingsOpen(false);
    setPluginsTargetBot(null);
    setPluginsReturnBot(null);
    if (onStep) {
      if (fromSettingsAddress) history.replaceState(next, "", "/");
      else history.replaceState(next, "");
    } else if (fromSettingsAddress) {
      history.replaceState(next, "", "/");
    }
  }

  // Opens the search surface over the client. The control that opened it takes
  // the focus back when the surface closes.
  function openSearch() {
    noteNavigation();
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
  function closeSearch(options: { force?: boolean } = {}) {
    noteNavigation();
    if (!searchOpen()) return;
    if (!options.force && isMobile() && onPhoneStep()) {
      backWithFallback(() => {
        setSearchOpen(false);
        const next: Screen = { ...screen(), search: false };
        writeHistory(next, { replace: true });
      });
      return;
    }
    setSearchOpen(false);
    if (options.force === true && isMobile() && screenOf(history.state).search) {
      const next: Screen = { ...screen(), search: false };
      writeHistory(next, { replace: true });
    }
  }

  // The result takes Search's history step so Back never reopens a blank search.
  function leaveSearchForChat(chat: string) {
    noteNavigation();
    clearStrayPage();
    const groupTarget = chatState.groups.some((known) => known.id === chat);
    // Read the origin before switching to Chats: a Board or all-tasks Search
    // keeps a background Chat id, and the target Thread must name the surface
    // Back actually returns to.
    const origin = groupTarget ? sourceOrigin() : undefined;
    searchReturnFocus = null;
    setPluginsTargetBot(null);
    setPluginsReturnBot(null);
    if (view() === "bots") deps.chat().closeBotPage();
    setSearchOpen(false);
    setView("chats");
    const next: Screen = {
      chat,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    };
    navigateReplacingTransient(next, {
      ownsStep: searchOwnsStep(),
      origin,
    });
  }

  function searchOwnsStep(): boolean {
    return isMobile() && screenOf(history.state).search === true;
  }

  // The Board result takes Search's history step, then opens the Board itself.
  function leaveSearchForBoard(board: string, focus?: BoardFocus | null) {
    noteNavigation();
    searchReturnFocus = null;
    setSearchOpen(false);
    const ownsStep = searchOwnsStep();
    openBoard(board, { replace: ownsStep, focus: focus ?? null, jump: !ownsStep });
  }

  // Opens a Page whose own Chat, Group, and Board are all gone in the shell's
  // own viewer. Plugins inerts the main area and hides it on a phone, so the
  // viewer leaves Plugins for the main shell first. The phone's history takes
  // the viewer's step in place of Search rather than walking back into it.
  function showPage(page: string) {
    noteNavigation();
    searchReturnFocus = null;
    // The shell viewer covers the main area, so a Settings dialog that was
    // covering it gives way to the Page instead of hiding it behind a modal.
    if (settingsOpen()) finishCloseSettings();
    if (isMobile()) {
      history.replaceState(
        withExtras({ ...screen(), settings: false, search: false, section: null }),
        "",
      );
    }
    setStrayPage(page);
  }

  // Opens one search result at its place. A result whose place this page cannot
  // open leaves the surface on screen rather than dropping the User nowhere.
  function openSearchResult(kind: SearchKind, result: SearchResult): boolean {
    if (kind === "bot") {
      const bot = chatState.bots.find((known) => known.id === result.id);
      if (bot === undefined) return false;
      const chatId =
        chatState.chats.find((known) => known.bot === bot.id)?.id ??
        bot.chat ??
        bot.viewer_chat ??
        "";
      if (chatId === "") return false;
      leaveSearchForChat(chatId);
      void chat().openBotChat(bot, { recordHistory: false });
      return true;
    }
    // A Board result names its Board in `place`, so it opens the Board
    // container instead of borrowing a Chat or Group surface. The Space returns
    // Board-name hits with no author/snippet and Board Canvas hits with an
    // author or snippet: Board-name hits land on Tasks, Canvas hits on Canvas.
    if (kind === "board") {
      const id = result.place ?? result.id;
      const isCanvasHit = result.author != null || result.snippet != null;
      leaveSearchForBoard(id, { tab: isCanvasHit ? "canvas" : "tasks" });
      return true;
    }
    const place = result.place ?? null;
    const found = chatState.chats.find((known) => known.id === result.place);
    const group = chatState.groups.find((known) => known.id === result.place);
    if (group && (kind === "group" || kind === "message" || kind === "file" || kind === "canvas")) {
      // The Canvas is a modal document rather than a Message or Thread to
      // focus, so the request opens it when the Chat mounts.
      if (kind === "canvas") requestGroupView(group.id, "canvas");
      leaveSearchForChat(group.id);
      void chat().selectGroup(group, null, result.message, {
        recordHistory: false,
        overlayHistoryMode: "replace",
      });
      return true;
    }
    if (found !== undefined && (kind === "message" || kind === "file")) {
      leaveSearchForChat(found.id);
      void chat().selectChat(found, null, result.message, {
        recordHistory: false,
        overlayHistoryMode: "replace",
      });
      return true;
    }
    // A Page opens in the viewer of the conversation that holds it, or of the
    // Board it was authored in; a Page whose Chat, Group, and Board are all
    // gone opens in the shell's own viewer rather than nowhere.
    if (kind === "page") {
      if (group !== undefined) {
        requestPageOpen(group.id, result.id);
        leaveSearchForChat(group.id);
        void chat().selectGroup(group, null, null, {
          recordHistory: false,
          overlayHistoryMode: "replace",
        });
        return true;
      }
      if (found !== undefined) {
        requestPageOpen(found.id, result.id);
        leaveSearchForChat(found.id);
        void chat().selectChat(found, null, null, {
          recordHistory: false,
          overlayHistoryMode: "replace",
        });
        return true;
      }
      if (place !== null && deps.boards().some((known) => known.board === place)) {
        leaveSearchForBoard(place, { tab: "library", page: result.id });
        return true;
      }
      showPage(result.id);
      return true;
    }
    // A place that is neither a Chat nor a Group can be a Board whose list has
    // not answered, or whose read failed. The Boards list is not the authority
    // for Search: the Space returns Board Messages and Files whatever this page
    // has loaded, and the Board surface handles a missing or unreadable id.
    if (place !== null && (kind === "message" || kind === "file" || kind === "canvas")) {
      leaveSearchForBoard(
        place,
        kind === "file"
          ? { file: result.id, tab: "library" }
          : kind === "canvas"
            ? { tab: "canvas" }
            : { message: result.message ?? null },
      );
      return true;
    }
    return false;
  }

  // Runs one shortcut the keyboard layer names. Every shortcut has a visible
  // effect: the capability its name states.
  function rosterRows(): ChatShortcutRow[] {
    return [
      ...chatState.bots.map((bot) => ({ bot })),
      ...chatState.chats
        .filter((known) => known.bot_usable === false)
        .sort((left, right) => compareBotIds(left.id, right.id))
        .map((known) => ({ chat: known })),
    ];
  }

  function runShortcut(press: ShortcutMatch) {
    if (press.id === "search") {
      openSearch();
      return;
    }
    if (press.id === "triage") {
      deps.openTriage?.();
      return;
    }
    if (press.id === "new-bot") {
      if (!canCreateBot()) return;
      if (isMobile()) {
        // The form lives in the roster, which replaces the Chat on a phone.
        const roster: Screen = {
          view: "chats",
          chat: null,
          bot: null,
          settings: false,
          section: null,
          search: false,
          board: null,
        };
        remember(roster);
        void showScreen(roster);
      }
      setNewBotRequest((count) => count + 1);
      return;
    }
    if (press.id === "roster-row") {
      const rows = rosterRows();
      const row = rows[(press.row ?? 0) - 1];
      if (row) clearStrayPage();
      if (row?.bot) void chat().openBotChat(row.bot);
      else if (row?.chat) void chat().selectChat(row.chat);
      return;
    }
    // Alt+↑ and Alt+↓ walk the Chats in the roster's order. No open Chat starts
    // the walk at the end it moves toward.
    if (press.id === "previous-chat" || press.id === "next-chat") {
      const step = press.id === "next-chat" ? 1 : -1;
      const rows = rosterRows();
      const at = rows.findIndex(
        (row) =>
          row.chat?.id === chatState.activeChat?.id || row.bot?.id === chatState.activeChat?.bot,
      );
      const start = at === -1 ? (step === 1 ? -1 : rows.length) : at;
      const row = rows[start + step];
      if (row) clearStrayPage();
      if (row?.bot) void chat().openBotChat(row.bot);
      else if (row?.chat) void chat().selectChat(row.chat);
    }
  }

  // Puts a Settings section on screen, opening the dialog first when needed.
  // The dialog is one step of the phone's history, so a pane is a state of that
  // step rather than a screen of its own: choosing one rewrites the step, and
  // the phone's Back closes the sheet from any pane exactly as its Close
  // control does.
  function showSettingsSection(next: SettingsSection | null) {
    noteNavigation();
    if (next !== null && !settingsOpen()) openSettings();
    if (next === "plugins") {
      setLibraryOpenings((count) => count + 1);
    }
    setSettingsSection(next);
    // The step names the pane this choice shows rather than reading the
    // signal back: a signal write inside the press lands with the render, and
    // the history entry must agree with the pane the User chose.
    if (isMobile() || screenOf(history.state).settings) {
      replaceHistoryPreservingExtras({
        chat: openId(),
        view: view(),
        pluginsTab: pluginsTab(),
        settings: true,
        search: false,
        section: next,
        bot: chat().pageBotId(),
        board: board(),
      });
    }
  }

  // Chooses the section from the dialog's own list or another Settings
  // shortcut. Entering Plugins from the list starts on Discover; a plugin deep
  // link uses openPluginsTab so it keeps the tab it named.
  function chooseSettingsSection(next: SettingsSection | null) {
    if (next === "plugins" && settingsSection() !== "plugins") {
      setPluginsTab("discover");
      setPluginsTargetBot(null);
      setPluginsReturnBot(null);
    }
    if (next !== "plugins") {
      setPluginsTargetBot(null);
      setPluginsReturnBot(null);
    }
    showSettingsSection(next);
  }

  function selectPluginsTab(next: PluginsTab): void {
    noteNavigation();
    setPluginsTab(next);
    if (isMobile() || screenOf(history.state).settings) {
      replaceHistoryPreservingExtras({ ...screen(), pluginsTab: next });
    }
  }

  // On a compact screen the overview covers its Chat. It never selects a
  // settings Bot or asks for a settings snapshot.
  function openBotOverview() {
    noteNavigation();
    if (!chatState.activeChat || chatState.activeGroup) return;
    clearStrayPage();
    remember({ ...screen(), view: "bot-overview", bot: null });
    setView("bot-overview");
  }

  function closeBotOverview(focus: "title" | "composer" = "title") {
    noteNavigation();
    if (view() !== "bot-overview") return;
    clearStrayPage();
    returnFocus = focus;
    if (onPhoneStep()) {
      backWithFallback(() => {
        const next: Screen = { ...screen(), view: "chats", bot: null };
        writeHistory(next, { replace: true });
        setView("chats");
      });
      return;
    }
    setView("chats");
  }

  // Settings can be opened from either the overview or the Chat's own gear.
  function rememberBotOrigin() {
    returnToOverview = view() === "bot-overview";
  }

  function closeBotPanel() {
    noteNavigation();
    clearStrayPage();
    // The panel is closing, so a read it asked for belongs to a panel that is
    // gone: the count moves on, and the answer is dropped when it lands.
    returnFocus = "settings";
    // A phone's system Back leaves the panel the same way the panel's Back does.
    if (onPhoneStep()) {
      chat().invalidateBotReads();
      backWithFallback(() => {
        const target = returnToOverview ? "bot-overview" : "chats";
        const next: Screen = { ...screen(), view: target, bot: null };
        writeHistory(next, { replace: true });
        setView(target);
        chat().closeBotPage();
      });
      return;
    }
    setView(returnToOverview ? "bot-overview" : "chats");
    chat().closeBotPage();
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
  createTrackedEffect(() => {
    if (view() !== "bot-overview") return;
    return openShortcutLayer({ id: "bot-overview", close: closeBotOverview });
  });

  // The Chat whose header opened the panel takes the keyboard again when the
  // panel closes. The Chat is on screen by the time this effect runs, because a
  // view change renders before its effects do.
  createTrackedEffect(() => {
    if ((view() !== "chats" && view() !== "bot-overview") || !returnFocus) return;
    const target = returnFocus;
    returnFocus = null;
    const scope = ".chat-pane:not(.chat-pane--retiring)";
    const selector =
      target === "settings"
        ? `.computer__settings, ${scope} .chat__name`
        : `${scope} ${target === "composer" ? ".composer__input" : ".chat__name"}`;
    const focusTarget = (attempt = 0) => {
      if (target === "settings") {
        const gear = document.querySelector<HTMLElement>(".computer__settings");
        if (gear) {
          gear.focus({ preventScroll: true });
          return;
        }
        if (attempt < 8) {
          setTimeout(() => focusTarget(attempt + 1), 0);
          return;
        }
      }
      const found = document.querySelector<HTMLElement>(selector);
      if (found || attempt >= 8) {
        found?.focus({ preventScroll: true });
        return;
      }
      setTimeout(() => focusTarget(attempt + 1), 0);
    };
    queueMicrotask(() => focusTarget());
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

  // The window's title reads the chat runtime, which the composition root
  // creates after the route: the shell starts it once the models are built.
  function start(): void {
    // The desktop shell names the Space, and a rename reaches the title through
    // its attention channel.
    onSettled(() => {
      const spaces = spacePageBridge();
      if (!spaces) return;
      void spaces
        .getSpaceLabel()
        .then((label) => {
          if (label !== "") setSpaceName(label);
        })
        .catch(() => {});
      return spaces.onSpaceAttention((attention) => {
        if (attention.label !== undefined && attention.label !== "") {
          setSpaceName(attention.label);
        }
      });
    });
    createEffect(
      () => {
        const label = spaceName() ?? deps.hostedSpaceName() ?? location.hostname;
        const waiting = chat().waitingRequests?.() ?? chat().waitingBots();
        if (waiting > 0) return t("title.space.waiting", { count: waiting, label });
        if (chat().hasDirectUnread?.()) return t("title.space.unread", { label });
        return t("title.space", { label });
      },
      (title) => {
        document.title = title;
      },
    );
  }

  // The window's title names the Space it shows, with the count of the Bots that
  // wait for the User there, in the one shape the desktop shell parses.
  const [spaceName, setSpaceName] = createSignal<string | null>(null);

  onSettled(() => {
    mediaQuery = window.matchMedia("(max-width: 900px)");
    setIsMobile(mediaQuery.matches);
    onMediaChange = (event) => {
      setIsMobile(event.matches);
      // A Chat chosen while the window was wide still needs its Back entry.
      if (event.matches && openId() !== null) remember(screen(), true);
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
      // While the deck is suspended, Cmd/Ctrl+J brings it back even when a
      // dialog or full conversation owns the keyboard layer.
      if (press.id === "triage" && deps.triageSuspended?.() === true) {
        event.preventDefault();
        deps.openTriage?.();
        return;
      }
      // A dialog holds the keyboard: Escape closes it, and no other shortcut
      // reaches the client behind it.
      if (searchOpen() || settingsOpen() || shortcutLayerCount() > 0) return;
      event.preventDefault();
      runShortcut(press);
    };
    document.addEventListener("keydown", onKeydown);

    onPopState = () => {
      cancelPendingRouteBack();
      // A wide window's unrecorded overlays (the waiting sheet, Run details)
      // never owned a history step, so a Back/Forward that moves the screen
      // beneath them closes them instead of leaving them over another surface.
      if (!isMobile() && deps.triageSuspended?.() !== true) deps.dismissUnrecordedOverlays?.();
      // The entry the User landed on names the screen it showed, so a Back or a
      // Forward restores that screen: out of a detail, out of a surface, out of
      // a Chat, in that order.
      void restoreScreen();
    };
    window.addEventListener("popstate", onPopState);
  });

  onCleanup(() => {
    cancelPendingRouteBack();
    if (mediaQuery && onMediaChange) mediaQuery.removeEventListener("change", onMediaChange);
    if (wideQuery && onWideChange) wideQuery.removeEventListener("change", onWideChange);
    if (onPopState) window.removeEventListener("popstate", onPopState);
    if (onKeydown) document.removeEventListener("keydown", onKeydown);
    if (stopViewport) stopViewport();
    if (stopTheme) stopTheme();
  });

  return {
    isMobile,
    isWide,
    view,
    pluginsTab,
    pluginsTargetBot,
    pluginsReturnBot,
    setView: (next: ShellView) => {
      clearStrayPage();
      setView(next);
      noteNavigation();
    },
    navigationRevision,
    noteNavigation,
    board,
    setBoard,
    boardFocus,
    boardReveal,
    openBoard,
    requestBoardReveal,
    closeBoard,
    clearBoardReveal,
    settingsOpen,
    setSettingsOpen,
    searchOpen,
    setSearchOpen,
    strayPage,
    setStrayPage,
    settingsSection,
    setSettingsSection,
    newBotRequest,
    setNewBotRequest,
    libraryEvents,
    setLibraryEvents,
    libraryOpenings,
    setLibraryOpenings,
    taskEvents,
    setTaskEvents,
    boardEvents,
    setBoardEvents,
    boardContentEvents,
    setBoardContentEvents,
    boardOpenings,
    setBoardOpenings,
    threadRequest,
    setThreadRequest,
    openGroupThread,
    clearThreadRequest,
    clearBoardFocus,
    groupMembersRequest,
    setGroupMembersRequest,
    openGroupMembersRequest,
    clearGroupMembersRequest,
    computerEvents,
    setComputerEvents,
    ruleEvents,
    setRuleEvents,
    selectView,
    openPluginsTab,
    selectPluginsTab,
    showView,
    isAdmin,
    restoreScreen,
    screen,
    screenOf,
    remember,
    navigateLateral,
    navigateJump,
    navigateReplacingTransient,
    showScreen,
    openSettings,
    openSettingsLink,
    settingsSectionAtAddress,
    closeSettings,
    requestAccountFocus,
    leaveSettingsTo,
    openSearch,
    closeSearch,
    openSearchResult,
    runShortcut,
    chooseSettingsSection,
    openBotOverview,
    closeBotOverview,
    rememberBotOrigin,
    closeBotPanel,
    reset,
    start,
  };
}
