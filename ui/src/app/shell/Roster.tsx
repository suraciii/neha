import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  Loading,
  lazy,
  onCleanup,
  onSettled,
  Show,
} from "solid-js";
import type { BoardMenuAction } from "@/pages/boards";
import type {
  AttentionEntry,
  BoardView,
  Bot,
  Chat,
  Group,
  NotificationScope,
  SummonAttentionItem,
  User,
} from "@/shared/api";
import {
  type AppGuide,
  appDownloadStateFrom,
  GetAppsDialog,
  getAppsEntry,
  resolveAppGuide,
} from "@/shared/client-apps";
import { spaceInitial, spacePageBridge } from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import { botStateOf } from "@/shared/lib/bots";
import {
  currentClientEnvironment,
  resetAndReloadApp,
  wasAppInstalled,
  watchAppInstalled,
} from "@/shared/lib/browser";
import { computerUpdateBlocksConnection } from "@/shared/lib/computers";
import {
  compareBotIds,
  compareWaitingEntries,
  conversationWaitingForMe,
  type GroupWaiting,
  groupWaitingForMe,
  projectAttentionGroups,
  summonActionLabel,
} from "@/shared/lib/domain";
import { localizedFailureCopy } from "@/shared/lib/errors";
import { plainPreview, timeOfDay } from "@/shared/lib/format";
import {
  type BotModelReadiness,
  botModelReadiness,
  deploymentCreditGateOf,
} from "@/shared/lib/models";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import type { MenuCloseReason } from "@/shared/ui/Menu";
import type { PopoverPoint } from "@/shared/ui/Popover";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import { NewGroupSheet } from "./Groups";
import HostedSpaceChip from "./HostedSpaceChip";
import RosterAccountMenu from "./RosterAccountMenu";
import RosterBoardsSection from "./RosterBoardsSection";
import RosterBotsSection, { type RosterBotsRows } from "./RosterBotsSection";
import RosterGroupsSection, { type RosterGroupsRows } from "./RosterGroupsSection";
import RosterNewMenu from "./RosterNewMenu";
import { RosterBoardMenu, RosterBotMenu, RosterGroupMenu } from "./RosterRowMenu";
import type { RosterPorts } from "./rosterPorts";
import { createRowPressScope } from "./rowPress";
import "./Roster.css";

const NewBotForm = lazy(() => import("./NewBotForm"));

// The views beside the roster. Settings opens over the current view.
export type ShellView = "chats" | "bot-overview" | "bots" | "board" | "all-tasks";

// Hovering the Primary Bot while another Chat is open reveals its preview after
// a settle, and leaving it keeps the preview reachable for a moment so the
// pointer can cross the gap into it.
const PEEK_DELAY_MS = 260;
const PEEK_HIDE_MS = 110;

type RowMenuKind = "bot" | "group" | "board";

interface RowMenuState {
  kind: RowMenuKind;
  id: string;
  anchor: HTMLElement;
  // A context-menu press places the panel at the pointer; every other trigger
  // keeps the panel beside its anchor.
  point: PopoverPoint | null;
}

export default function Roster(props: RosterPorts) {
  // The shortcut starts typing immediately. Opening the sheet from the menu
  // on a phone leaves the soft keyboard closed until the User taps a field.
  const [naming, setNaming] = createSignal<"menu" | "shortcut" | null>(null);
  const [newGroupOpen, setNewGroupOpen] = createSignal(false);
  // Single Get the app dialog shared by the desktop footer icon and the
  // account menu item so the modal never mounts twice.
  const [appsOpen, setAppsOpen] = createSignal(false);
  const [appInstalled, setAppInstalled] = createSignal(wasAppInstalled());
  onCleanup(watchAppInstalled(() => setAppInstalled(wasAppInstalled())));
  const clientEnv = currentClientEnvironment();
  const pageLocation = () => ({
    origin: window.location.origin,
    protocol: window.location.protocol,
    hostname: window.location.hostname,
    href: window.location.href,
  });
  const appDownloads = createMemo(() => appDownloadStateFrom(props.chrome.deployment()));
  const appGuide = createMemo<AppGuide | null>(() => {
    const deployment = props.chrome.deployment();
    return deployment === null || deployment === undefined
      ? null
      : resolveAppGuide({
          env: clientEnv,
          deployment,
          downloads: appDownloads(),
          location: pageLocation(),
        });
  });
  const appEntry = createMemo(() => {
    const guide = appGuide();
    return guide === null ? null : getAppsEntry(clientEnv, guide);
  });
  // Ambient desktop-browser footer trigger: stays quiet on phones, inside the
  // Desktop or Android shell, and once the page is already installed as a PWA.
  const footerAppEntry = createMemo(() =>
    !props.chrome.mobile() &&
    !clientEnv.inNehaDesktopApp &&
    !clientEnv.inNehaAndroidApp &&
    !clientEnv.standalone &&
    !appInstalled()
      ? appEntry()
      : null,
  );
  // A quick jump closes the Get the app dialog before opening Settings so no
  // modal stacks over the destination pane.
  const jumpFromApps = (action?: () => void) =>
    action === undefined
      ? undefined
      : () => {
          setAppsOpen(false);
          action();
        };
  let newButton: HTMLButtonElement | undefined;
  // The Primary Bot's preview, shown while its Chat is not the one on screen.
  // It is a read-only look at the Chat's latest Message: opening it neither
  // switches the Chat nor clears its unread mark.
  const [peek, setPeek] = createSignal<HTMLButtonElement | null>(null);
  const [peekPanelEl, setPeekPanelEl] = createSignal<HTMLDivElement>();
  let peekTimer: ReturnType<typeof setTimeout> | undefined;
  let peekHideTimer: ReturnType<typeof setTimeout> | undefined;
  const [suppressPeekFocus, setSuppressPeekFocus] = createSignal(false);
  let list: HTMLDivElement | undefined;
  // The props the roster draws, indexed once per change instead of scanning a
  // list for every row on every render. A map keeps the first entry for a key,
  // the same entry a linear `find` answered with.
  const botsById = createMemo(() => {
    const map = new Map<string, Bot>();
    let primaryId: string | null = null;
    let ownedPrimary: Bot | undefined;
    const accountId = props.chrome.account().id;
    for (const bot of props.data.bots()) {
      if (!map.has(bot.id)) map.set(bot.id, bot);
      if (primaryId === null && bot.primary) primaryId = bot.id;
      if (ownedPrimary === undefined && bot.primary === true && bot.owner === accountId) {
        ownedPrimary = bot;
      }
    }
    return { map, primaryId, ownedPrimary };
  });
  const chatsByBot = createMemo(() => {
    const map = new Map<string, Chat>();
    for (const chat of props.data.chats()) {
      if (!map.has(chat.bot)) map.set(chat.bot, chat);
    }
    return map;
  });
  const usersById = createMemo(() => {
    const map = new Map<string, User>();
    for (const user of props.data.users() ?? []) {
      if (!map.has(user.id)) map.set(user.id, user);
    }
    return map;
  });
  const groupsById = createMemo(() => {
    const map = new Map<string, Group>();
    for (const group of props.data.groups() ?? []) {
      if (!map.has(group.id)) map.set(group.id, group);
    }
    return map;
  });
  const attentionByConversation = createMemo(() => {
    const map = new Map<string, AttentionEntry>();
    for (const entry of props.data.attention()) {
      const id = entry.conversation?.id ?? entry.conversationId;
      if (!id) continue;
      const existing = map.get(id);
      if (!existing || compareWaitingEntries(entry, existing) < 0) map.set(id, entry);
    }
    return map;
  });
  const groupWaitingByConversation = createMemo(() => {
    const map = new Map<string, GroupWaiting>();
    for (const group of props.data.groups() ?? []) {
      const waiting = groupWaitingForMe(group.id, props.data.attention());
      if (waiting) map.set(group.id, waiting);
    }
    return map;
  });
  const boardsById = createMemo(() => {
    const map = new Map<string, BoardView>();
    for (const board of [...(props.data.boards() ?? []), ...(props.data.archivedBoards() ?? [])]) {
      if (!map.has(board.board)) map.set(board.board, board);
    }
    return map;
  });
  const boardWaiting = createMemo(() => {
    const waiting: Record<string, NonNullable<ReturnType<typeof conversationWaitingForMe>>> = {};
    for (const board of boardsById().values()) {
      const summary = conversationWaitingForMe(
        board.board,
        props.data.attention(),
        props.data.attentionSummons?.() ?? [],
        props.data.attentionTaskRequests?.() ?? [],
      );
      if (summary) waiting[board.board] = summary;
    }
    return waiting;
  });
  // A Chat whose Bot is no longer usable keeps its place after the Bot rows.
  // The identifier order is the same ordinal order the Bot rows use.
  const unavailableChats = createMemo(() =>
    props.data
      .chats()
      .filter((chat) => chat.bot_usable === false)
      .sort((left, right) => compareBotIds(left.id, right.id)),
  );
  // The solo home needs confirmed container lists before it can claim there
  // are none; a list that has not answered yet is unknown, not empty.
  const containerLists = () => ({
    groups: props.data.groups(),
    boards: props.data.boards(),
    archivedBoards: props.data.archivedBoards(),
  });
  const containersKnown = () => {
    const lists = containerLists();
    return (
      lists.groups !== undefined && lists.boards !== undefined && lists.archivedBoards !== undefined
    );
  };
  const containers = () => {
    const lists = containerLists();
    return Boolean(
      (lists.groups?.length ?? 0) ||
        (lists.boards?.length ?? 0) ||
        (lists.archivedBoards?.length ?? 0),
    );
  };
  const solo = () =>
    !props.data.workspaceFailed() &&
    !props.data.readFailed() &&
    containersKnown() &&
    botsById().ownedPrimary !== undefined &&
    props.data.bots().length === 1 &&
    unavailableChats().length === 0;
  const modifier = () => {
    if (!solo() || props.chrome.collapsed()) return "";
    if (!containers()) return "roster--solo-primary";
    return props.chrome.mobile() ? "roster--solo-with-containers" : "";
  };
  // The shared action projection, so the roster entry and the sheet agree on
  // what waits.
  const attentionCounts = () => {
    const groups = props.data.attentionGroups();
    if (groups !== undefined) return groups.counts;
    return projectAttentionGroups({
      entries: props.data.attention(),
      summons: props.data.attentionSummons?.() ?? [],
      taskRequests: props.data.attentionTaskRequests?.() ?? [],
      outcomes: [],
      boards: [...(props.data.boards() ?? []), ...(props.data.archivedBoards() ?? [])],
      groups: props.data.groups() ?? [],
      account: props.chrome.account(),
    }).counts;
  };
  // The authoritative waiting count from attention_list when the Space supplies
  // it; an older Space falls back to the local attention projection.
  const waitingCount = () => {
    const provided = props.data.waitingRequests?.();
    if (typeof provided === "number") return provided;
    if (props.chrome.notifications.muted({ kind: "space" })) return 0;
    return attentionCounts().waiting;
  };
  const blockingUpdates = () =>
    (props.data.computerUpdates() ?? []).filter((notice) =>
      computerUpdateBlocksConnection(notice.status),
    );
  const inboxVisible = () => waitingCount() > 0 || blockingUpdates().length > 0;
  // The inbox entry appears for the authoritative waiting count or a blocking
  // Computer update. The numeric badge truncates at 99+, and a blocking update
  // with zero waiting requests shows a quiet dot instead of a count.
  const attentionLabel = () => {
    const waiting = waitingCount();
    if (waiting > 0) return t("attention.roster.inboxWaiting", { count: waiting });
    const updates = blockingUpdates();
    if (updates.length === 0) return null;
    const hasComputerUpdate = updates.some((notice) => notice.status === "update_required");
    const hasSpaceOutdated = updates.some((notice) => notice.status === "space_outdated");
    if (hasComputerUpdate && hasSpaceOutdated) return t("attention.roster.updatesNeeded");
    if (hasSpaceOutdated) return t("attention.roster.spaceUpdate");
    return t("attention.roster.computerUpdate");
  };
  const inboxCount = () => {
    const waiting = waitingCount();
    if (waiting <= 0) return null;
    return waiting > 99 ? "99+" : String(waiting);
  };
  // The resident menus own their own open state, but the peek must wait while
  // any of them owns the keyboard. The count lets one menu close without
  // clearing a menu another one still has open.
  const [residentMenuCount, setResidentMenuCount] = createSignal(0);
  // One row menu at a time across Bots, Groups, and Boards, so opening one
  // always puts the previous one away.
  const [rowMenu, setRowMenu] = createSignal<RowMenuState | null>(null);
  // A refusal shown inside the open menu, such as a notification change the
  // Space refused or a failed Board restore.
  const [rowMenuError, setRowMenuError] = createSignal<string | null>(null);
  // The Board row menu's Restore write keeps that Board's item unavailable
  // until it settles, like the notification toggle. It is tracked by Board so
  // closing and reopening the menu cannot start a second archive write.
  const [restoringBoard, setRestoringBoard] = createSignal<string | null>(null);
  const [restoringGroup, setRestoringGroup] = createSignal<string | null>(null);
  async function restoreGroupFromMenu(group: Group) {
    if (restoringGroup() === group.id || !props.actions.onGroupRestore) return;
    setRestoringGroup(group.id);
    setRowMenuError(null);
    const refused = await props.actions.onGroupRestore(group);
    setRestoringGroup(null);
    if (refused === null) closeRowMenu();
    else setRowMenuError(refused);
  }

  function noteResidentMenu(open: boolean) {
    setResidentMenuCount((count) => Math.max(0, count + (open ? 1 : -1)));
  }
  // Which Board list the roster shows: the active Boards by default, the
  // archived ones on request. The Board section renders it; the scroll effect
  // below also needs to know whether the active Board is listed.
  const [showArchivedBoards, setShowArchivedBoards] = createSignal(false);
  const hasArchivedBoards = () => (props.data.archivedBoards() ?? []).length > 0;
  const visibleBoards = createMemo(() =>
    showArchivedBoards() && hasArchivedBoards()
      ? (props.data.archivedBoards() ?? [])
      : (props.data.boards() ?? []),
  );
  const visibleBoardIds = createMemo(() => new Set(visibleBoards().map((known) => known.board)));
  createEffect(
    () => hasArchivedBoards(),
    (archived) => {
      if (!archived) setShowArchivedBoards(false);
    },
  );
  const pressScope = createRowPressScope();
  onCleanup(pressScope.dispose);

  // Chats, Groups, and Boards share one scrolling list. Whichever row a link,
  // search result, or creation opened is the row the reader needs to see.
  createEffect(
    () => {
      const boardId = props.selection.activeBoardId();
      if (boardId) {
        const listed = visibleBoardIds().has(boardId);
        return listed ? `board:${boardId}` : null;
      }
      const groupId = props.selection.activeGroup()?.id;
      const chatId = props.selection.activeChat()?.id;
      const id = groupId ?? chatId;
      const listed = groupId
        ? groupsById().has(groupId)
        : chatId !== null && chatId !== undefined
          ? props.data.bots().length > 0 || unavailableChats().length > 0
          : false;
      return listed ? id : null;
    },
    (id) => {
      if (id === null || id === undefined) return;
      queueMicrotask(() => {
        list?.querySelector<HTMLElement>(".roster__row.is-active")?.scrollIntoView?.({
          block: "nearest",
        });
      });
    },
  );

  // The desktop shell gives a Space page its own name and a count of the waits
  // in the other Spaces, never the list itself. The browser reaches one Space.
  const spaces = spacePageBridge();
  const [spaceLabel, setSpaceLabel] = createSignal<string | null>(null);
  const [otherWaiting, setOtherWaiting] = createSignal(0);
  const [spacesOpen, setSpacesOpen] = createSignal(false);
  const [spaceChip, setSpaceChip] = createSignal<HTMLButtonElement>();
  const [updateButton, setUpdateButton] = createSignal<HTMLButtonElement>();
  const [updatingApp, setUpdatingApp] = createSignal(false);
  const [updateFailed, setUpdateFailed] = createSignal(false);
  // The label the shell names, or the host until its answer lands.
  const spaceName = () => spaceLabel() ?? location.hostname;
  const spaceChipLabel = () =>
    t("spaces.chip.aria", {
      label: spaceName(),
      count: otherWaiting(),
    });
  const updateTip = useTooltip({
    content: () => (updateFailed() ? t("outdated.failed") : t("roster.updateTooltip")),
    anchor: updateButton,
    disabled: () => !props.chrome.collapsed() || !props.chrome.updateAvailable(),
    describe: () => false,
    keyboardFocusOnly: true,
  });
  createEffect(
    () => props.chrome.updateAvailable() === true,
    (available) => {
      if (!available) {
        setUpdatingApp(false);
        setUpdateFailed(false);
      }
    },
  );
  async function applyAppUpdate(): Promise<void> {
    if (updatingApp()) return;
    setUpdatingApp(true);
    setUpdateFailed(false);
    const started = await (props.chrome.onReloadApp ?? resetAndReloadApp)();
    if (!started) {
      setUpdatingApp(false);
      setUpdateFailed(true);
    }
  }
  const spaceChipTip = useTooltip({
    content: spaceChipLabel,
    anchor: spaceChip,
    disabled: () => !spaces || spacesOpen(),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  onSettled(() => {
    if (!spaces) return;
    void spaces
      .getSpaceLabel()
      .then((label) => {
        if (label !== "") setSpaceLabel(label);
      })
      .catch(() => {});
    // The shell tells the page when the waits in the other Spaces change; the
    // count comes from that one place, so a page does not ask for the list. A
    // rename reaches the chip the same way: the payload carries the new label.
    const stopAttention = spaces.onSpaceAttention((attention) => {
      setOtherWaiting(attention.waiting);
      if (attention.label !== undefined && attention.label !== "") {
        setSpaceLabel(attention.label);
      }
    });
    // The chip opens a view of the shell's own. The page cannot see when it
    // closes, so the word comes back with the window's focus.
    const closeChip = () => setSpacesOpen(false);
    window.addEventListener("focus", closeChip);
    return () => {
      stopAttention();
      window.removeEventListener("focus", closeChip);
    };
  });

  // The chip names the picker's place on the page in CSS pixels; the shell puts
  // the picker there.
  function openSpaces() {
    if (!spaces) return;
    const rect = spaceChip()?.getBoundingClientRect();
    if (!rect) return;
    spaces.openSpaces({ x: rect.x, y: rect.y, width: rect.width, height: rect.height }, locale());
    setSpacesOpen(true);
  }

  // The role the account holds, in the User's words.
  const roleLabel = () =>
    t(
      props.chrome.account().role === "owner"
        ? "roster.role.owner"
        : props.chrome.account().role === "admin"
          ? "roster.role.admin"
          : "roster.role.member",
    );

  // The Chat this page holds for one Bot. A Bot's Chat exists for as long as
  // the Bot does, so a Chat the page has not read yet is still named by it.
  function chatOf(bot: Bot): Chat | null {
    return (
      chatsByBot().get(bot.id) ??
      (props.selection.activeChat()?.bot === bot.id ? props.selection.activeChat() : null)
    );
  }

  // The owner of a Bot this User does not own, by the name the Space lists. An
  // owner the page cannot name keeps a plain shared mark rather than a made-up
  // name.
  function ownerOf(bot: Bot): string | null {
    if (bot.owner === props.chrome.account().id) return null;
    return usersById().get(bot.owner)?.display_name ?? t("roster.shared");
  }

  // The Model readiness of a Chat's Bot, or null while the catalog is unknown
  // or the Chat's Bot is no longer usable.
  function modelReadinessOf(bot: Bot, chat: Chat | null): BotModelReadiness | null {
    if (chat?.bot_usable === false) return null;
    const models = props.data.models();
    if (models === undefined) return null;
    return botModelReadiness(
      bot,
      models,
      props.data.providers() ?? [],
      props.data.allowPersonalProviders(),
      deploymentCreditGateOf(props.data.deploymentCredit()),
    );
  }

  // The one state a row says, from the client's shared precedence: an unanswered
  // Approval or Question first, then a working Run, then the unread answer, then
  // a Bot that lacks a usable Model, and otherwise no state (the row shows the
  // preview). A waiting approval or credential request, or a soft summon, in
  // this private Chat makes its Bot row wait even when the Space's own
  // projection has not caught up yet.
  function stateOf(
    bot: Bot,
    chat: Chat | null,
    entry: AttentionEntry | undefined,
    summon?: SummonAttentionItem,
  ) {
    const summonDetail =
      summon === undefined ? null : summon.reason.trim() || summonActionLabel(summon.kind);
    const base = (() => {
      if (chat === null) {
        return botStateOf(
          entry === undefined && summon === undefined
            ? {}
            : { waiting: true, detail: entry?.detail ?? summonDetail },
        );
      }
      const connectionUncertain = props.data.connectionUncertain?.() === true;
      const recorded = props.data.statuses()[chat.id] ?? null;
      const status = connectionUncertain && recorded === "working" ? null : recorded;
      return botStateOf({
        // A Bot row marks waiting only for its own L1 entry; the coarse Chat
        // status also reflects another member's shared wait and must not tint
        // this list.
        status: status === "waiting" ? null : status,
        waiting: entry !== undefined || summon !== undefined,
        unread: props.data.unread()[chat.id] === true,
        detail: entry?.detail ?? summonDetail,
        progress: props.data.progress()[chat.id] ?? null,
      });
    })();
    if (base.text !== null) return base;
    const readiness = modelReadinessOf(bot, chat);
    if (readiness === "needs_setup") {
      return { tone: "attention" as const, mark: "waiting" as const, text: t("roster.needsModel") };
    }
    if (readiness === "model_unavailable") {
      return {
        tone: "attention" as const,
        mark: "waiting" as const,
        text: t("roster.modelUnavailable"),
      };
    }
    return base;
  }

  function backgroundLabel(chat: Chat | null): string {
    if (props.data.connectionUncertain?.() === true) return "";
    if ((chat?.background?.length ?? 0) === 0) return "";
    return t("chat.working");
  }

  // What the row says under the Bot's name when no state applies: the latest
  // Message, or what the Chat would say once it holds one.
  function previewOf(bot: Bot, chat: Chat | null): string {
    if (chat === null) return t("roster.start");
    const recorded = props.data.previews()[chat.id];
    if (recorded && "text" in recorded) {
      if (recorded.text) {
        const account = props.chrome.account();
        const copy = localizedFailureCopy(
          recorded.text,
          undefined,
          locale(),
          account.role === "owner" || account.role === "admin",
        );
        return plainPreview(copy === null ? recorded.text : t(copy.key, copy.params));
      }
      if (recorded.card) return t("roster.app");
      return recorded.file ? t("roster.file") : t("roster.startChat", { name: bot.name });
    }
    if (recorded && "error" in recorded) return t("roster.openChat");
    return t("roster.startChat", { name: bot.name });
  }

  // A Conversation's unfinished composer text, cleaned for the row's one-line
  // preview. Empty text is no draft.
  function draftOf(conversationId: string | null): string {
    if (conversationId === null) return "";
    const raw = props.data.drafts()?.[conversationId];
    if (raw === undefined || raw.trim() === "") return "";
    return plainPreview(raw);
  }

  // When the latest Message landed, as the record wrote the time.
  function timeOf(chat: Chat | null): string | null {
    if (chat === null) return null;
    const recorded = props.data.previews()[chat.id];
    if (!recorded || !("text" in recorded) || recorded.at === undefined) return null;
    return timeOfDay(recorded.at);
  }

  const primaryBot = () => botsById().ownedPrimary;
  const primaryChat = () => {
    const bot = primaryBot();
    return bot === undefined ? null : chatOf(bot);
  };
  const primaryDraft = () => {
    const chat = primaryChat();
    return chat === null ? "" : draftOf(chat.id);
  };
  const primaryModelNotReady = () => {
    const bot = primaryBot();
    if (bot === undefined) return false;
    const readiness = modelReadinessOf(bot, chatOf(bot));
    return readiness === "needs_setup" || readiness === "model_unavailable";
  };
  const primaryModelSetup = (): (() => void) | undefined => {
    const bot = primaryBot();
    if (bot === undefined || !primaryModelNotReady()) return undefined;
    if (props.chrome.account().is_admin && props.nav.onOpenModelsSettings) {
      return props.nav.onOpenModelsSettings;
    }
    if (
      props.data.allowPersonalProviders() !== false &&
      bot.access.kind === "owner_only" &&
      props.nav.onOpenPersonalModelsSettings
    ) {
      return props.nav.onOpenPersonalModelsSettings;
    }
    return undefined;
  };

  // A Board view replaces the conversation and owns the selected mark.
  const chatSurfaceActive = () => !props.selection.activeBoardId();

  function clearPeekTimers() {
    clearTimeout(peekTimer);
    clearTimeout(peekHideTimer);
    peekTimer = undefined;
    peekHideTimer = undefined;
  }

  function schedulePeek(run: () => void) {
    peekTimer = setTimeout(run, PEEK_DELAY_MS);
  }

  function closePeek() {
    clearPeekTimers();
    setPeek(null);
  }

  function openPeek(row: HTMLButtonElement) {
    if (props.chrome.mobile() || peek() === row || !row.isConnected) return;
    // Another surface owns the keyboard or the screen; the preview waits.
    if (rowMenu() !== null || residentMenuCount() > 0) return;
    const box = row.getBoundingClientRect();
    if (box.top < 0 || box.bottom > window.innerHeight) return;
    clearPeekTimers();
    setPeek(row);
  }

  function cancelPeekHide() {
    clearTimeout(peekHideTimer);
    peekHideTimer = undefined;
  }

  function hidePeekSoon() {
    clearTimeout(peekTimer);
    peekTimer = undefined;
    clearTimeout(peekHideTimer);
    peekHideTimer = setTimeout(() => {
      peekHideTimer = undefined;
      if (peek() === null) return;
      const active = document.activeElement;
      if (peek()?.parentElement?.contains(active) || peekPanelEl()?.contains(active)) return;
      if (peekPanelEl()?.matches(":hover")) return;
      closePeek();
    }, PEEK_HIDE_MS);
  }

  // A programmatic focus (returning from a menu, or opening a Chat) is not a
  // request to preview: only a reader's own click or Tab is.
  function focusQuiet(element: HTMLElement | null | undefined) {
    if (!element) return;
    setSuppressPeekFocus(true);
    element.focus();
    queueMicrotask(() => {
      setSuppressPeekFocus(false);
    });
  }

  createEffect(
    () => peek(),
    (row) => {
      if (!row) return;
      // A window that loses focus puts the preview away; none of it touches
      // the Chat underneath.
      window.addEventListener("blur", closePeek);
      return () => window.removeEventListener("blur", closePeek);
    },
  );

  // Moving to another Chat, or leaving the Chat for a Board, drops the preview
  // at once.
  createEffect(
    () =>
      [
        props.selection.activeChat()?.id,
        props.selection.activeGroup()?.id,
        props.selection.activeBoardId(),
        props.chrome.mobile(),
        botsById().primaryId,
      ] as const,
    () => closePeek(),
  );

  function chatBotName(chat: Chat): string {
    return chat.bot_name ?? botsById().map.get(chat.bot)?.name ?? t("chat.title");
  }

  function open(bot: Bot, chat: Chat | null, waiting?: AttentionEntry) {
    // A Bot row follows its own private Chat; a Group or Board wait lights
    // that container's row instead of mirroring here.
    if (chat === null) props.actions.onStart(bot);
    else props.actions.onChat(chat, waiting);
  }

  function rowMenuFor(kind: RowMenuKind, id: string) {
    const menu = rowMenu();
    return menu?.kind === kind && menu.id === id ? menu : null;
  }

  // Opening any row menu closes the preview and clears the refusal an earlier
  // menu showed.
  function openRowMenu(
    kind: RowMenuKind,
    id: string,
    anchor: HTMLElement,
    point: PopoverPoint | null,
  ) {
    closePeek();
    setRowMenuError(null);
    setRowMenu({ kind, id, anchor, point });
  }

  function closeRowMenu(returnFocus = true) {
    const menu = rowMenu();
    setRowMenu(null);
    setRowMenuError(null);
    if (menu === null || !returnFocus) return;
    const fallback =
      menu.kind === "bot"
        ? `[data-bot-row="${menu.id}"]`
        : menu.kind === "group"
          ? `[data-group-row="${menu.id}"]`
          : `[data-board-row="${menu.id}"]`;
    focusQuiet(menu.anchor.isConnected ? menu.anchor : list?.querySelector<HTMLElement>(fallback));
  }

  // The menu panel closes itself on Escape, an outside press, or Tab; a
  // chosen item waits for its own action to close the menu, so a refused
  // Mute or Restore keeps its explanation on screen.
  function onRowMenuClose(reason: MenuCloseReason) {
    if (reason === "select") return;
    closeRowMenu(reason === "escape");
  }

  // One row's pointer and keyboard triggers: a plain click activates the row,
  // a right-click or the keyboard menu key opens its menu, and a touch long
  // press opens the same menu without a following click switching the screen.
  function rowPressHandlers(kind: RowMenuKind, id: () => string, activate: () => void) {
    return pressScope.row({
      onActivate: () => {
        if (rowMenu() !== null) closeRowMenu(false);
        activate();
      },
      onOpenMenu: (anchor, point) => openRowMenu(kind, id(), anchor, point),
    });
  }

  async function toggleBotMute(bot: Bot) {
    const scope: NotificationScope = { kind: "bot", bot: bot.id };
    if (props.chrome.notifications.busy(scope)) return;
    setRowMenuError(null);
    const saved = await props.chrome.notifications.change(
      scope,
      !props.chrome.notifications.muted(scope),
    );
    if (rowMenu()?.kind !== "bot" || rowMenu()?.id !== bot.id) return;
    if (saved) closeRowMenu();
    else setRowMenuError(t("notify.error"));
  }

  async function toggleGroupMute(group: Group) {
    const scope: NotificationScope = { kind: "group", group: group.id };
    if (props.chrome.notifications.busy(scope)) return;
    setRowMenuError(null);
    const saved = await props.chrome.notifications.change(
      scope,
      !props.chrome.notifications.muted(scope),
    );
    if (rowMenu()?.kind !== "group" || rowMenu()?.id !== group.id) return;
    if (saved) closeRowMenu();
    else setRowMenuError(t("notify.error"));
  }

  async function toggleBoardMute(board: BoardView) {
    const scope: NotificationScope = { kind: "board", board: board.board };
    if (props.chrome.notifications.busy(scope)) return;
    setRowMenuError(null);
    const saved = await props.chrome.notifications.change(
      scope,
      !props.chrome.notifications.muted(scope),
    );
    if (rowMenu()?.kind !== "board" || rowMenu()?.id !== board.board) return;
    if (saved) closeRowMenu();
    else setRowMenuError(t("notify.error"));
  }

  async function restoreBoardFromMenu(board: BoardView) {
    if (props.actions.onBoardRestore === undefined || restoringBoard() !== null) return;
    setRowMenuError(null);
    setRestoringBoard(board.board);
    let refused: string | null;
    try {
      refused = await props.actions.onBoardRestore(board);
    } finally {
      setRestoringBoard((current) => (current === board.board ? null : current));
    }
    if (rowMenu()?.kind !== "board" || rowMenu()?.id !== board.board) return;
    if (refused === null) closeRowMenu();
    else setRowMenuError(refused);
  }

  // The open Board row menu resolves its Board from the current lists, so an
  // archived or renamed Board shows its latest state.
  const boardMenuBoard = () => {
    const menu = rowMenu();
    if (menu?.kind !== "board") return null;
    return boardsById().get(menu.id) ?? null;
  };
  const botMenuBot = () => {
    const menu = rowMenu();
    return menu?.kind === "bot" ? (botsById().map.get(menu.id) ?? null) : null;
  };
  const botMenuChat = () => {
    const known = botMenuBot();
    return known === null ? null : chatOf(known);
  };
  const groupMenuGroup = () => {
    const menu = rowMenu();
    return menu?.kind === "group" ? (groupsById().get(menu.id) ?? null) : null;
  };
  // A Bot, Group, or Board removed by another client while its row menu is
  // open closes the menu instead of leaving a dead anchor and stranded state.
  createEffect(
    () => {
      const menu = rowMenu();
      if (menu === null) return false;
      if (menu.kind === "board") return boardMenuBoard() === null;
      if (menu.kind === "bot") return !props.data.bots().some((bot) => bot.id === menu.id);
      return !(props.data.groups() ?? []).some((group) => group.id === menu.id);
    },
    (orphaned) => {
      if (orphaned) {
        setRowMenu(null);
        setRowMenuError(null);
      }
    },
  );

  function runBoardMenuAction(board: BoardView, action: BoardMenuAction) {
    switch (action) {
      case "share":
        closeRowMenu();
        props.actions.onBoardSettings?.(board, "share");
        return;
      case "settings":
        closeRowMenu();
        props.actions.onBoardSettings?.(board, "settings");
        return;
      case "info":
        closeRowMenu();
        props.actions.onBoardInfo?.(board);
        return;
      case "mute":
        void toggleBoardMute(board);
        return;
      case "archive":
        closeRowMenu();
        props.actions.onBoardArchive?.(board);
        return;
      case "restore":
        void restoreBoardFromMenu(board);
        return;
      case "delete":
        closeRowMenu();
        props.actions.onBoardDelete?.(board);
        return;
    }
  }

  function nameBot(from: "menu" | "shortcut") {
    props.actions.onNameBot();
    setNaming(from);
  }

  function focusNewBotTrigger() {
    queueMicrotask(() => {
      // A shortcut can open the dialog over a Chat on a phone, where the
      // roster's plus is not visible. Return focus to the surface that opened
      // it instead of leaving the keyboard on the body.
      if (newButton?.checkVisibility && !newButton.checkVisibility()) {
        document.querySelector<HTMLElement>(".chat__name, .page__back")?.focus();
      } else {
        newButton?.focus();
      }
    });
  }

  function openNewGroup() {
    props.actions.onNameBot();
    setNewGroupOpen(true);
  }

  function closeNewGroup() {
    setNewGroupOpen(false);
    queueMicrotask(() => newButton?.focus());
  }

  // The New Bot shortcut asks the roster for the form it owns.
  let requestedNewBot = 0;
  createTrackedEffect(() => {
    const request = props.chrome.newBotRequest();
    if (request === requestedNewBot) return;
    requestedNewBot = request;
    if (!props.data.canCreateBot() || naming()) return;
    nameBot("shortcut");
  });

  // A row menu names one Chat. Leaving that Chat clears any refusal the menu
  // showed, so the next Bot's menu never opens on the previous Chat's error.
  createEffect(
    () => props.selection.activeChat()?.id ?? props.selection.activeGroup()?.id ?? null,
    () => {
      setRowMenuError(null);
    },
  );

  // What the Bot rows read from the roster: the shared row menu and peek
  // state, and the helpers that name a row's state and preview.
  const botsRows: RosterBotsRows = {
    attentionByConversation,
    unavailableChats,
    chatOf,
    ownerOf,
    stateOf,
    modelReadinessOf,
    previewOf,
    draftOf,
    timeOf,
    chatBotName,
    backgroundLabel,
    chatSurfaceActive,
    open,
    rowPressHandlers,
    rowMenuFor,
    openRowMenu,
    closeRowMenu,
    peek,
    openPeek,
    closePeek,
    hidePeekSoon,
    cancelPeekHide,
    focusQuiet,
    peekPanel: peekPanelEl,
    setPeekPanel: setPeekPanelEl,
    suppressPeekFocus,
    clearPeekTimers,
    schedulePeek,
  };

  // What the Group rows read from the roster: the shared row menu and press
  // scope, and the draft preview helper.
  const groupsRows: RosterGroupsRows = {
    attentionByConversation,
    groupWaitingByConversation,
    chatSurfaceActive,
    rowPressHandlers,
    rowMenuFor,
    openRowMenu,
    closeRowMenu,
    draftOf,
  };

  function soloDock() {
    return (
      <Show when={props.chrome.mobile()}>
        <div class="roster__solo-dock">
          <Show when={!primaryModelNotReady()}>
            <button
              class="roster__solo-entry"
              type="button"
              data-solo-entry
              onClick={() => {
                const bot = primaryBot();
                if (bot !== undefined) props.actions.onWrite?.(bot);
              }}
            >
              <span class="roster__solo-entry-text">
                <Show
                  when={primaryDraft() !== ""}
                  fallback={t("chat.placeholder", { name: primaryBot()?.name ?? "" })}
                >
                  <span class="roster__draft-prefix">{t("roster.draftPrefix")}</span>
                  {primaryDraft()}
                </Show>
              </span>
              <Icon name="arrow-up" />
            </button>
          </Show>
          <Show when={primaryModelNotReady() && primaryModelSetup() !== undefined}>
            <button
              class="roster__solo-setup"
              type="button"
              data-solo-setup
              onClick={() => primaryModelSetup()?.()}
            >
              {t("chat.onboarding.openModels")}
            </button>
          </Show>
        </div>
      </Show>
    );
  }

  return (
    <aside
      id="bot-roster"
      class={`roster${props.chrome.collapsed() ? " roster--collapsed" : ""}${modifier() ? ` ${modifier()}` : ""}`}
      aria-label={t("roster.list")}
    >
      <header class="roster__head">
        <Show when={props.chrome.collapsed()}>
          <IconButton
            class="roster__expand"
            icon="columns"
            label={t("roster.expand")}
            size="sm"
            shape="circle"
            variant="quiet"
            onClick={() => props.chrome.onExpand?.()}
          />
        </Show>
        <Show when={spaces}>
          <button
            class="spacechip spacechip--compact"
            type="button"
            ref={setSpaceChip}
            aria-haspopup="menu"
            aria-expanded={spacesOpen() ? "true" : "false"}
            aria-label={spaceChipLabel()}
            onMouseEnter={spaceChipTip.onMouseEnter}
            onMouseLeave={spaceChipTip.onMouseLeave}
            onPointerDown={spaceChipTip.onPointerDown}
            onFocus={spaceChipTip.onFocusIn}
            onBlur={spaceChipTip.onFocusOut}
            onClick={openSpaces}
          >
            <span class="spacemark spacemark--current" aria-hidden="true">
              {spaceInitial(spaceName())}
            </span>
            <span class="spacechip__label">{spaceName()}</span>
            <Icon name="chevron-down" size="sm" class="spacechip__caret" />
            <Show when={otherWaiting() > 0}>
              <span class="spacechip__count">{otherWaiting()}</span>
            </Show>
          </button>
          <TooltipPopover
            anchor={spaceChip()}
            open={spaceChipTip.open()}
            tooltipId={spaceChipTip.tooltipId}
            content={spaceChipLabel()}
            onClose={spaceChipTip.hide}
          />
        </Show>
        <Show when={!spaces && props.chrome.hostedSpace()}>
          {(hosted) => (
            <HostedSpaceChip
              name={hosted().name}
              yourSpacesUrl={hosted().yourSpacesUrl}
              role={roleLabel()}
              mobile={props.chrome.mobile()}
              onSettings={() => props.nav.onSpaceSettings?.()}
            />
          )}
        </Show>
        <Show when={inboxVisible()}>
          <IconButton
            icon="inbox"
            label={attentionLabel() ?? t("attention.section.waiting")}
            badge={
              <Show
                when={inboxCount()}
                fallback={<span class="roster__inbox-dot" data-attention-dot aria-hidden="true" />}
              >
                {(count) => (
                  <span class="roster__inbox-count" data-attention-count>
                    {count()}
                  </span>
                )}
              </Show>
            }
            size="sm"
            shape="circle"
            variant="quiet"
            class="roster__inbox"
            data-attention-inbox
            ariaHasPopup="dialog"
            onClick={() => props.nav.onOpenAttention?.()}
          />
        </Show>
        <IconButton
          class="roster__search"
          icon="search"
          label={t("search.open")}
          size="sm"
          shape="circle"
          variant="quiet"
          ariaHasPopup="dialog"
          ariaExpanded={Boolean(props.selection.searchOpen())}
          ariaKeyshortcuts="Meta+K Control+K"
          onClick={() => {
            if (props.chrome.collapsed()) props.chrome.onExpand?.();
            props.nav.onSearch();
          }}
        />
        <RosterNewMenu
          canCreateBot={props.data.canCreateBot()}
          modelsLoaded={props.data.models() !== undefined}
          createBotBlockedReason={
            props.data.models() === undefined || props.data.canCreateBot()
              ? undefined
              : t(
                  props.chrome.account().is_admin
                    ? "roster.new.blocked.admin"
                    : "roster.new.blocked.member",
                )
          }
          onCreateGroup={props.actions.onCreateGroup ? openNewGroup : undefined}
          onCreateBoard={props.actions.onCreateBoard}
          naming={naming() !== null}
          onNewBot={() => nameBot("menu")}
          onTrigger={(button) => {
            newButton = button;
          }}
          onOpenChange={noteResidentMenu}
        />
      </header>

      {props.chrome.homeBanner()}

      <nav class="roster__nav" aria-label={t("roster.nav")}>
        <div class="roster__list" ref={list} onScroll={closePeek}>
          <Show
            when={
              props.data.readFailed() &&
              !props.data.workspaceFailed() &&
              (props.data.bots().length > 0 || (props.data.groups() ?? []).length > 0) &&
              props.selection.activeChat() === null &&
              (props.selection.activeGroup() ?? null) === null
            }
          >
            <EmptyState
              size="sm"
              align="start"
              live
              class="roster__empty"
              title={t("roster.readFailed")}
              action={
                <Button size="sm" onClick={props.actions.onRetryWorkspace}>
                  {t("boot.retry")}
                </Button>
              }
            />
          </Show>
          <Show when={naming()}>
            <FaultBoundary
              modal
              onClose={() => {
                setNaming(null);
                focusNewBotTrigger();
              }}
            >
              <Loading fallback={null}>
                <NewBotForm
                  fromShortcut={naming() === "shortcut"}
                  computers={props.data.computers()}
                  commands={props.data.commands()}
                  defaultPersonalModelLabel={props.data.defaultPersonalModelLabel()}
                  onCreate={(name, computer, picture, instructions, description) =>
                    props.actions.onCreateBot(name, computer, picture, instructions, description)
                  }
                  onCreateFromTemplate={props.actions.onCreateFromTemplate}
                  onTemplatePreview={props.actions.onTemplatePreview}
                  onOpenComputers={
                    props.nav.onOpenComputers
                      ? () => {
                          setNaming(null);
                          props.nav.onOpenComputers?.();
                        }
                      : undefined
                  }
                  onCancel={() => {
                    setNaming(null);
                    focusNewBotTrigger();
                  }}
                  onCreated={() => setNaming(null)}
                />
              </Loading>
            </FaultBoundary>
          </Show>
          <Show
            when={modifier() === "roster--solo-primary"}
            fallback={
              <Show
                when={modifier() === "roster--solo-with-containers"}
                fallback={
                  <div class="roster__entries">
                    <RosterBotsSection
                      data={props.data}
                      selection={props.selection}
                      actions={props.actions}
                      nav={props.nav}
                      chrome={props.chrome}
                      rows={botsRows}
                    />
                    <RosterGroupsSection
                      data={props.data}
                      selection={props.selection}
                      actions={props.actions}
                      chrome={props.chrome}
                      rows={groupsRows}
                    />
                    <RosterBoardsSection
                      boards={props.data.boards()}
                      unread={props.data.unread()}
                      waitingSummary={boardWaiting()}
                      muted={(board) =>
                        props.chrome.notifications.muted({ kind: "space" }) ||
                        props.chrome.notifications.muted({ kind: "board", board: board.board })
                      }
                      archivedBoards={props.data.archivedBoards()}
                      boardSummaries={props.data.boardSummaries()}
                      activeBoardId={props.selection.activeBoardId()}
                      onBoard={(board) => {
                        if (rowMenu() !== null) closeRowMenu(false);
                        props.actions.onBoard?.(board);
                      }}
                      showArchived={showArchivedBoards()}
                      onShowArchived={setShowArchivedBoards}
                      mobile={props.chrome.mobile()}
                      onOpenMenu={(board, anchor, point) =>
                        openRowMenu("board", board.board, anchor, point)
                      }
                      onCloseMenu={() => closeRowMenu()}
                      menuOpen={(board) => rowMenuFor("board", board.board) !== null}
                    />
                  </div>
                }
              >
                <div class="roster__solo-lane">
                  <RosterBotsSection
                    data={props.data}
                    selection={props.selection}
                    actions={props.actions}
                    nav={props.nav}
                    chrome={props.chrome}
                    rows={botsRows}
                    solo
                  />
                </div>
                <div class="roster__entries">
                  <RosterGroupsSection
                    data={props.data}
                    selection={props.selection}
                    actions={props.actions}
                    chrome={props.chrome}
                    rows={groupsRows}
                  />
                  <RosterBoardsSection
                    boards={props.data.boards()}
                    unread={props.data.unread()}
                    waitingSummary={boardWaiting()}
                    muted={(board) =>
                      props.chrome.notifications.muted({ kind: "space" }) ||
                      props.chrome.notifications.muted({ kind: "board", board: board.board })
                    }
                    archivedBoards={props.data.archivedBoards()}
                    boardSummaries={props.data.boardSummaries()}
                    activeBoardId={props.selection.activeBoardId()}
                    onBoard={(board) => {
                      if (rowMenu() !== null) closeRowMenu(false);
                      props.actions.onBoard?.(board);
                    }}
                    showArchived={showArchivedBoards()}
                    onShowArchived={setShowArchivedBoards}
                    mobile={props.chrome.mobile()}
                    onOpenMenu={(board, anchor, point) =>
                      openRowMenu("board", board.board, anchor, point)
                    }
                    onCloseMenu={() => closeRowMenu()}
                    menuOpen={(board) => rowMenuFor("board", board.board) !== null}
                  />
                </div>
              </Show>
            }
          >
            <div class="roster__solo-canvas">
              <div class="roster__solo-lane">
                <RosterBotsSection
                  data={props.data}
                  selection={props.selection}
                  actions={props.actions}
                  nav={props.nav}
                  chrome={props.chrome}
                  rows={botsRows}
                  solo
                />
              </div>
              {soloDock()}
            </div>
          </Show>
        </div>
      </nav>

      <RosterBotMenu
        data={props.data}
        actions={props.actions}
        chrome={props.chrome}
        open={rowMenu()?.kind === "bot" && botMenuBot() !== null}
        anchor={rowMenu()?.kind === "bot" ? rowMenu()?.anchor : undefined}
        point={rowMenu()?.kind === "bot" ? (rowMenu()?.point ?? null) : null}
        menuId={rowMenu()?.kind === "bot" ? (rowMenu()?.id ?? null) : null}
        bot={botMenuBot()}
        chat={botMenuChat()}
        error={rowMenuError()}
        panelRef={(element) => {
          const menu = rowMenu();
          if (menu?.kind === "bot") {
            element.id = `bot-menu-${menu.id}`;
            element.dataset.botMenu = menu.id;
            element.dataset.botMenuPanel = menu.id;
          }
        }}
        onClose={onRowMenuClose}
        onCloseMenu={closeRowMenu}
        onToggleMute={(bot) => void toggleBotMute(bot)}
      />
      <RosterGroupMenu
        data={props.data}
        actions={props.actions}
        chrome={props.chrome}
        open={rowMenu()?.kind === "group" && groupMenuGroup() !== null}
        anchor={rowMenu()?.kind === "group" ? rowMenu()?.anchor : undefined}
        point={rowMenu()?.kind === "group" ? (rowMenu()?.point ?? null) : null}
        menuId={rowMenu()?.kind === "group" ? (rowMenu()?.id ?? null) : null}
        group={groupMenuGroup()}
        error={rowMenuError()}
        restoring={restoringGroup() === groupMenuGroup()?.id}
        panelRef={(element) => {
          const menu = rowMenu();
          if (menu?.kind === "group") {
            element.dataset.groupMenu = menu.id;
            element.dataset.groupMenuPanel = menu.id;
          }
        }}
        onClose={onRowMenuClose}
        onCloseMenu={closeRowMenu}
        onToggleMute={(group) => void toggleGroupMute(group)}
        onRestore={(group) => void restoreGroupFromMenu(group)}
      />
      <RosterBoardMenu
        data={props.data}
        chrome={props.chrome}
        open={rowMenu()?.kind === "board" && boardMenuBoard() !== null}
        anchor={rowMenu()?.kind === "board" ? rowMenu()?.anchor : undefined}
        point={rowMenu()?.kind === "board" ? (rowMenu()?.point ?? null) : null}
        menuId={rowMenu()?.kind === "board" ? (rowMenu()?.id ?? null) : null}
        board={boardMenuBoard()}
        error={rowMenuError()}
        restoring={restoringBoard() === boardMenuBoard()?.board}
        panelRef={(element) => {
          const menu = rowMenu();
          if (menu?.kind === "board") {
            element.dataset.boardMenu = menu.id;
            element.dataset.boardMenuPanel = menu.id;
          }
        }}
        onClose={onRowMenuClose}
        onAction={runBoardMenuAction}
      />

      <Show when={props.chrome.updateAvailable()}>
        <div class="roster__update" data-roster-update>
          <Show
            when={!props.chrome.collapsed()}
            fallback={
              <>
                <span
                  class="sr-only"
                  role={updateFailed() ? "alert" : "status"}
                  aria-live={updateFailed() ? "assertive" : "polite"}
                >
                  {updateFailed() ? t("outdated.failed") : t("roster.updateAvailable")}
                </span>
                <button
                  ref={setUpdateButton}
                  class={`roster__update-icon${updateFailed() ? " is-failed" : ""}`}
                  type="button"
                  disabled={updatingApp()}
                  aria-label={updateFailed() ? t("outdated.failed") : t("roster.updateTooltip")}
                  onMouseEnter={updateTip.onMouseEnter}
                  onMouseLeave={updateTip.onMouseLeave}
                  onPointerDown={updateTip.onPointerDown}
                  onFocus={updateTip.onFocusIn}
                  onBlur={updateTip.onFocusOut}
                  onClick={() => void applyAppUpdate()}
                >
                  <Icon name={updateFailed() ? "alert" : "repeat"} size="sm" />
                </button>
                <TooltipPopover
                  anchor={updateButton()}
                  open={updateTip.open()}
                  tooltipId={updateTip.tooltipId}
                  content={updateFailed() ? t("outdated.failed") : t("roster.updateTooltip")}
                  onClose={updateTip.hide}
                />
              </>
            }
          >
            <span
              class="roster__update-text"
              role={updateFailed() ? "alert" : "status"}
              aria-live={updateFailed() ? "assertive" : "polite"}
            >
              {updateFailed() ? t("outdated.failed") : t("roster.updateAvailable")}
            </span>
            <Button
              variant="quiet"
              size="sm"
              class="roster__update-action"
              disabled={updatingApp()}
              onClick={() => void applyAppUpdate()}
            >
              {updatingApp() ? t("roster.updating") : t("roster.updateAction")}
            </Button>
          </Show>
        </div>
      </Show>

      <footer class="roster__foot">
        <RosterAccountMenu
          accountName={props.chrome.account().display_name}
          role={roleLabel()}
          soloLocal={props.data.soloLocal()}
          lockedOutIfSignedOut={props.chrome.lockedOutIfSignedOut()}
          consoleLinks={props.chrome.consoleLinks()}
          deployment={props.chrome.deployment()}
          onSettings={props.nav.onSettings}
          onOpenAccountSettings={props.nav.onOpenAccountSettings}
          onOpenNotifications={props.nav.onOpenNotifications}
          onOpenConnect={props.nav.onOpenConnect}
          onOpenRemoteAccess={props.nav.onOpenRemoteAccess}
          onOpenGetApps={() => setAppsOpen(true)}
          onSignOut={props.nav.onSignOut}
          onOpenChange={noteResidentMenu}
        />
        <Show when={footerAppEntry()}>
          {(entry) => (
            <IconButton
              icon={entry().icon}
              label={t(entry().label)}
              class="roster__get-apps"
              onClick={() => setAppsOpen(true)}
            />
          )}
        </Show>
        <IconButton
          icon="gear"
          label={t("roster.settings")}
          class="roster__settings"
          onClick={props.nav.onSettings}
        />
      </footer>
      <Show when={appsOpen() ? props.chrome.deployment() : null}>
        {(deployment) => (
          <Loading fallback={null}>
            <GetAppsDialog
              deployment={deployment()}
              downloads={appDownloads()}
              location={pageLocation()}
              env={clientEnv}
              onOpenNotifications={jumpFromApps(props.nav.onOpenNotifications)}
              onOpenConnect={jumpFromApps(props.nav.onOpenConnect)}
              onOpenRemoteAccess={jumpFromApps(props.nav.onOpenRemoteAccess)}
              onClose={() => setAppsOpen(false)}
            />
          </Loading>
        )}
      </Show>
      <Show when={newGroupOpen()}>
        <NewGroupSheet
          account={props.chrome.account()}
          soloLocal={props.data.soloLocal()}
          users={props.data.users() ?? []}
          bots={props.data.bots()}
          computers={props.data.computers()}
          onCreate={(name, users, bots, isPublic, description) =>
            props.actions.onCreateGroup?.(name, users, bots, isPublic, description) ??
            Promise.resolve(t("error.generic"))
          }
          onClose={closeNewGroup}
        />
      </Show>
    </aside>
  );
}
