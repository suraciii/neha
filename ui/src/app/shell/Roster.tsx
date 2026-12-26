import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  For,
  Loading,
  lazy,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar, MemberPictures } from "@/entities/bot";
import { type BoardMenuAction, boardMenuItems } from "@/pages/boards";
import type { GroupAction } from "@/pages/chat";
import type {
  Account,
  AttentionEntry,
  BoardView,
  Bot,
  BotPicture,
  Chat,
  ChatStatus,
  Commands,
  Computer,
  ComputerUpdateNotice,
  DeploymentConfig,
  Group,
  Model,
  NotificationScope,
  PlanProgress,
  Preview,
  Provider,
  RelevantPreview,
  User,
} from "@/shared/api";
import { isGroup } from "@/shared/api";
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
  type AttentionGroups,
  canManageGroup,
  compareBotIds,
  projectAttentionGroups,
} from "@/shared/lib/domain";
import { failureCodeOf, failureKey } from "@/shared/lib/errors";
import { plainPreview, timeOfDay } from "@/shared/lib/format";
import { isContextMenuKey, shouldYieldToNativeContextMenu } from "@/shared/lib/interaction";
import { botModelReadiness } from "@/shared/lib/models";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { type MenuCloseReason, MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import Popover, { type PopoverPoint } from "@/shared/ui/Popover";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import type { ConsoleLinks } from "./consoleLinks";
import { GroupRow, NewGroupSheet } from "./Groups";
import HostedSpaceChip from "./HostedSpaceChip";
import RosterAccountMenu from "./RosterAccountMenu";
import RosterAppsMenu from "./RosterAppsMenu";
import RosterBoardsSection from "./RosterBoardsSection";
import RosterNewMenu from "./RosterNewMenu";
import "./Roster.css";

const NewBotForm = lazy(() => import("./NewBotForm"));

// The views beside the roster. Settings opens over the current view.
export type ShellView =
  "chats" | "bot-overview" | "bots" | "plugins" | "boards" | "board" | "all-tasks" | "automations";

const LONG_PRESS_MS = 500;
const LONG_PRESS_MOVE_PX = 10;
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

interface RosterProps {
  account: Account;
  // A one-person Local Deployment has no other people to add to a new Group.
  soloLocal?: boolean;
  // Signing out this Desktop client would lock the User out of a personal
  // Local Space, so the account menu withholds Sign out.
  lockedOutIfSignedOut?: boolean;
  // Every Bot the User owns or may use, in record order.
  bots: Bot[];
  // The Space's Users, so a row names the owner of a Bot this User does not
  // own. A Space can be read by a User who does not read the People list, so an
  // unknown owner keeps a plain shared mark. A page that hands none in still
  // draws the shared mark.
  users?: User[];
  // The Chats this page knows, one per Bot at most.
  chats: Chat[];
  groups?: Group[];
  // The Chat on screen, so its row reads as the one open.
  activeChat: Chat | null;
  activeGroup?: Group | null;
  // What each Chat's latest Message says, and when it landed.
  previews: Record<string, Preview>;
  // Unfinished composer text by Conversation, shown as a draft preview.
  drafts?: Record<string, string>;
  // What each Chat is doing right now, from the Space and the record's events.
  statuses: Record<string, ChatStatus>;
  // A shell-owned note above the list, such as the home-screen hint a phone
  // gets after its first browser connect.
  homeBanner?: JSX.Element;
  // How many entries of each working Chat's plan are done, when the page knows
  // the plan.
  progress: Record<string, PlanProgress>;
  groupStatuses?: Record<string, ChatStatus>;
  groupProgress?: Record<string, PlanProgress>;
  groupWaitingOn?: (group: Group) => string | null | undefined;
  // The Chats, Groups, and Boards with direct (L2) unread activity or a
  // manual-unread mark.
  unread: Record<string, boolean>;
  // Conversations with an unread `@mention` of the signed-in User.
  mentionUnread?: Record<string, boolean>;
  // Latest relevant unread Message preview per Conversation (e.g. a Group
  // Thread reply or `@mention`).
  relevantPreviews?: Record<string, RelevantPreview>;
  // Explicitly marks a Conversation unread or read from its row menu.
  onMarkUnread?: (conversationId: string, unread: boolean) => void;
  // Every approval and credential request that waits for the User. A row whose
  // Chat holds one says what waits.
  attention: AttentionEntry[];
  // Local Computers the Space says need an update or have one available.
  // Only UpdateRequired can add the inbox entry on its own; UpdateAvailable
  // stays quiet until the sheet is open.
  computerUpdates?: ComputerUpdateNotice[];
  // The one shared action projection for the roster entry, the waiting sheet,
  // and the Primary Bot's digest card. When a caller only supplies the older
  // attention lists, the roster derives the same counts itself.
  attentionGroups?: AttentionGroups;
  // Whether the workspace's lists read at all, so an empty roster never claims
  // the Space has no Bots.
  workspaceFailed: boolean;
  // Whether the last workspace read failed after an earlier one succeeded.
  readFailed: boolean;
  // Reads the workspace again.
  onRetryWorkspace: () => void;
  // The Plugins row reads as the one open while a library view is on screen.
  libraryOpen: boolean;
  // The readable Boards, so the roster lists them beside Chats and Groups.
  boards?: BoardView[];
  archivedBoards?: BoardView[];
  // Per-Board working state and open Task count for Roster rows.
  boardSummaries?: Record<string, { working: boolean; openCount: number }>;
  // The Board on screen, so its row reads as the one open.
  activeBoardId?: string | null;
  boardsOpen?: boolean;
  onCreateBoard?: () => void;
  allTasksOpen?: boolean;
  automationsOpen?: boolean;
  // The Computers a new Bot may work on.
  computers: Computer[];
  // The Space's Models and Providers once the workspace read has landed, so a
  // row whose Bot has no usable Model shows a quiet readiness line instead of a
  // normal preview. Omitted while the workspace is still opening.
  models?: Model[];
  providers?: Provider[];
  // The live Space policy allowing Personal Models. Absent keeps the
  // pre-policy reading, where a private Bot may use one.
  allowPersonalProviders?: boolean;
  // Whether the Space has a Model a new Bot can run with: the client creates
  // no Bot before one exists.
  canCreateBot: boolean;
  // The Personal Model a new Bot binds to when the Space has no default Model,
  // named in the New Bot form so the binding is never silent.
  defaultPersonalModelLabel?: string;
  // Whether the viewport shows one surface at a time, so the New Bot form
  // rises from the bottom as a sheet.
  mobile: boolean;
  // The reader folded the desktop roster to its 88px avatar rail.
  collapsed?: boolean;
  onExpand?: () => void;
  // Opens the Bot's Chat and then its details panel.
  onDetails: (bot: Bot) => void;
  // Asks the App to confirm deletion of this Bot.
  onDelete: (bot: Bot) => void;
  // Creates a Bot, and answers what the Space said when it made none.
  onCreateBot: (
    name: string,
    computer?: string,
    picture?: BotPicture,
    instructions?: string,
    description?: string,
  ) => Promise<string | null>;
  // The command transport the New Bot form's template preview reads.
  commands?: Commands;
  // Creates a Bot from a `.neha-bot` digest the New Bot form uploaded and
  // previewed, and opens its Chat. Answers a refusal for the form to show.
  onCreateFromTemplate?: (
    file: string,
    name: string,
    computer?: string,
    plugins?: string[],
  ) => Promise<string | null>;
  // Opens the Chat a row's Bot names.
  onChat: (chat: Chat, waiting?: AttentionEntry) => void;
  onGroup?: (group: Group, waiting?: AttentionEntry) => void;
  onCreateGroup?: (
    name: string,
    users: string[],
    bots: string[],
    isPublic: boolean,
    description?: string,
  ) => Promise<string | null>;
  // Opens the one Group's settings sheet: its name and description.
  onGroupSettings?: (group: Group) => void;
  // Asks the shell to confirm leaving, archiving, or deleting this Group.
  onGroupAction?: (group: Group, action: GroupAction) => void;
  // Restores an archived Group directly from its row menu.
  onGroupRestore?: (group: Group) => Promise<string | null>;
  // Opens the Chat a Bot names when this page has not read it yet.
  onStart: (bot: Bot) => void;
  // Reads the Computers the roster's forms describe, before they offer them.
  onNameBot: () => void;
  // Opens the search surface over the client.
  onSearch: () => void;
  // Whether the search surface is open, so the entry reads as the one open.
  searchOpen: boolean;
  // How many times the New Bot shortcut asked for the form. The roster owns
  // the form, so the shortcut only counts requests.
  newBotRequest: number;
  onPlugins: () => void;
  onBoards?: () => void;
  onBoard?: (board: BoardView) => void;
  // Board row actions open the shell's sheets and confirmations, so a Board
  // that is not on screen still shares, archives, restores, or deletes in
  // place.
  onBoardSettings?: (board: BoardView, tab: "settings" | "share") => void;
  onBoardInfo?: (board: BoardView) => void;
  onBoardArchive?: (board: BoardView) => void;
  onBoardRestore?: (board: BoardView) => Promise<string | null>;
  onBoardDelete?: (board: BoardView) => void;
  // Opens the Space-wide waiting sheet from the quiet inbox in the head.
  onOpenAttention?: () => void;
  onAllTasks?: () => void;
  onAutomations?: () => void;
  onSettings: () => void;
  // Opens Settings on this device's notification settings, from the Get the
  // app dialog an already installed Home Screen app opens.
  onOpenNotifications?: () => void;
  // Opens Settings on the Connect phone view, where an installed Android app pairs.
  onOpenConnect?: () => void;
  // Opens the desktop shell's Remote Access view for a Local Space on this computer.
  onOpenRemoteAccess?: () => void;
  // Opens Settings → Computers in its pairing-add flow. The empty 0-Bot state
  // offers it on every viewport, including the phone's Roster home.
  onOpenComputers?: () => void;
  // The Hosted Space this browser serves, when its deployment gave the client
  // a Your Spaces page. Absent in the desktop shell, which reads its own list,
  // and in a Local Space, which has no deployment.
  hostedSpace?: { name: string | null; yourSpacesUrl: string } | null;
  // Opens Settings on this Space's Space group, from the Hosted chip.
  onSpaceSettings?: () => void;
  // The Console pages the account menu links to on a Hosted Space; null on a
  // Local Space, whose account menu keeps Settings and Sign out alone.
  consoleLinks?: ConsoleLinks | null;
  // The Deployment this page resolved, which names the installers the account
  // menu's Get the app item offers. Absent keeps the menu without the item.
  deployment?: DeploymentConfig | null;
  // The Space greeted with a newer compatible client release; shows a quiet
  // monochrome update row above the account footer.
  updateAvailable?: boolean;
  // Optional reload callback override for tests; defaults to resetAndReloadApp.
  onReloadApp?: () => Promise<boolean>;
  onSignOut: () => void;
  notificationBusy: (scope: NotificationScope) => boolean;
  notificationMuted: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
}

export default function Roster(props: RosterProps) {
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
  const appDownloads = createMemo(() => appDownloadStateFrom(props.deployment));
  const appGuide = createMemo<AppGuide | null>(() => {
    const deployment = props.deployment;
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
    !props.mobile &&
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
  let peekPanel: HTMLDivElement | undefined;
  let peekTimer: ReturnType<typeof setTimeout> | undefined;
  let peekHideTimer: ReturnType<typeof setTimeout> | undefined;
  let suppressPeekFocus = false;
  let list: HTMLDivElement | undefined;
  // The props the roster draws, indexed once per change instead of scanning a
  // list for every row on every render. A map keeps the first entry for a key,
  // the same entry a linear `find` answered with.
  const botsById = createMemo(() => {
    const map = new Map<string, Bot>();
    let primaryId: string | null = null;
    for (const bot of props.bots) {
      if (!map.has(bot.id)) map.set(bot.id, bot);
      if (primaryId === null && bot.primary) primaryId = bot.id;
    }
    return { map, primaryId };
  });
  const chatsByBot = createMemo(() => {
    const map = new Map<string, Chat>();
    for (const chat of props.chats) {
      if (!map.has(chat.bot)) map.set(chat.bot, chat);
    }
    return map;
  });
  const usersById = createMemo(() => {
    const map = new Map<string, User>();
    for (const user of props.users ?? []) {
      if (!map.has(user.id)) map.set(user.id, user);
    }
    return map;
  });
  const groupsById = createMemo(() => {
    const map = new Map<string, Group>();
    for (const group of props.groups ?? []) {
      if (!map.has(group.id)) map.set(group.id, group);
    }
    return map;
  });
  const attentionByConversation = createMemo(() => {
    const map = new Map<string, AttentionEntry>();
    for (const entry of props.attention) {
      const id = entry.conversation?.id;
      if (id !== undefined && !map.has(id)) map.set(id, entry);
    }
    return map;
  });
  const attentionByBotGroup = createMemo(() => {
    const map = new Map<string, AttentionEntry>();
    for (const entry of props.attention) {
      if (entry.bot === null || entry.conversation === null) continue;
      if (!isGroup(entry.conversation) || map.has(entry.bot)) continue;
      map.set(entry.bot, entry);
    }
    return map;
  });
  const boardsById = createMemo(() => {
    const map = new Map<string, BoardView>();
    for (const board of [...(props.boards ?? []), ...(props.archivedBoards ?? [])]) {
      if (!map.has(board.board)) map.set(board.board, board);
    }
    return map;
  });
  const boardWaiting = createMemo(() => {
    const waiting: Record<string, boolean> = {};
    for (const entry of props.attention) {
      const id = entry.conversationId ?? entry.conversation?.id;
      if (id && boardsById().has(id)) waiting[id] = true;
    }
    return waiting;
  });
  // A Chat whose Bot is no longer usable keeps its place after the Bot rows.
  // The identifier order is the same ordinal order the Bot rows use.
  const unavailableChats = createMemo(() =>
    props.chats
      .filter((chat) => chat.bot_usable === false)
      .sort((left, right) => compareBotIds(left.id, right.id)),
  );
  // The shared action projection, so the roster entry and the sheet agree on
  // what waits.
  const attentionCounts = () => {
    const groups = props.attentionGroups;
    if (groups !== undefined) return groups.counts;
    return projectAttentionGroups({
      entries: props.attention,
      outcomes: [],
      boards: [...(props.boards ?? []), ...(props.archivedBoards ?? [])],
      groups: props.groups ?? [],
      account: props.account,
    }).counts;
  };
  // The inbox entry appears only for work the reader can act on: waiting
  // requests, retries, and a required Computer update. Completed outcomes and
  // routine progress stay in the digest and the sheet, never the roster.
  const attentionLabel = () => {
    const counts = attentionCounts();
    if (counts.waiting > 0) return t("attention.section.waiting");
    if (counts.retryable > 0) return t("attention.section.retryable");
    const blockingUpdates = (props.computerUpdates ?? []).filter((notice) =>
      computerUpdateBlocksConnection(notice.status),
    );
    if (blockingUpdates.length === 0) return null;
    const hasComputerUpdate = blockingUpdates.some((notice) => notice.status === "update_required");
    const hasSpaceOutdated = blockingUpdates.some((notice) => notice.status === "space_outdated");
    if (hasComputerUpdate && hasSpaceOutdated) return t("attention.roster.updatesNeeded");
    if (hasSpaceOutdated) return t("attention.roster.spaceUpdate");
    return t("attention.roster.computerUpdate");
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
    if (restoringGroup() === group.id || !props.onGroupRestore) return;
    setRestoringGroup(group.id);
    setRowMenuError(null);
    const refused = await props.onGroupRestore(group);
    setRestoringGroup(null);
    if (refused === null) closeRowMenu();
    else setRowMenuError(refused);
  }

  // The Board row menu's single panel keeps its data hooks in step when the
  // reader opens another Board's menu without closing the first.
  let boardMenuPanel: HTMLDivElement | undefined;
  createEffect(
    () => rowMenu(),
    (menu) => {
      if (boardMenuPanel === undefined) return;
      if (menu?.kind === "board") {
        boardMenuPanel.dataset.boardMenu = menu.id;
        boardMenuPanel.dataset.boardMenuPanel = menu.id;
      } else {
        delete boardMenuPanel.dataset.boardMenu;
        delete boardMenuPanel.dataset.boardMenuPanel;
      }
    },
  );

  function noteResidentMenu(open: boolean) {
    setResidentMenuCount((count) => Math.max(0, count + (open ? 1 : -1)));
  }
  // Which Group list the roster shows: active Groups by default, archived ones
  // on request when any exist.
  const [showArchivedGroups, setShowArchivedGroups] = createSignal(false);
  const activeGroups = createMemo(() =>
    (props.groups ?? []).filter((group) => group.archived !== true),
  );
  const archivedGroups = createMemo(() =>
    (props.groups ?? []).filter((group) => group.archived === true),
  );
  const hasArchivedGroups = () => archivedGroups().length > 0;
  const visibleGroups = createMemo(() =>
    showArchivedGroups() && hasArchivedGroups() ? archivedGroups() : activeGroups(),
  );
  createEffect(
    () => hasArchivedGroups(),
    (archived) => {
      if (!archived) setShowArchivedGroups(false);
    },
  );
  // Which Board list the roster shows: the active Boards by default, the
  // archived ones on request. The Board section renders it; the scroll effect
  // below also needs to know whether the active Board is listed.
  const [showArchivedBoards, setShowArchivedBoards] = createSignal(false);
  const hasArchivedBoards = () => (props.archivedBoards ?? []).length > 0;
  const visibleBoards = createMemo(() =>
    showArchivedBoards() && hasArchivedBoards()
      ? (props.archivedBoards ?? [])
      : (props.boards ?? []),
  );
  const visibleBoardIds = createMemo(() => new Set(visibleBoards().map((known) => known.board)));
  createEffect(
    () => hasArchivedBoards(),
    (archived) => {
      if (!archived) setShowArchivedBoards(false);
    },
  );
  let pendingLongPress: { row: HTMLElement; cancel: () => void } | null = null;
  let longPressTrigger: HTMLElement | null = null;
  let longPressMouseDown: HTMLElement | null = null;

  // Chats, Groups, and Boards share one scrolling list. Whichever row a link,
  // search result, or creation opened is the row the reader needs to see.
  createEffect(
    () => {
      const boardId = props.activeBoardId;
      if (boardId) {
        const listed = visibleBoardIds().has(boardId);
        return listed ? `board:${boardId}` : null;
      }
      const groupId = props.activeGroup?.id;
      const chatId = props.activeChat?.id;
      const id = groupId ?? chatId;
      const listed = groupId
        ? groupsById().has(groupId)
        : chatId !== null && chatId !== undefined
          ? props.bots.length > 0 || unavailableChats().length > 0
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
    disabled: () => !props.collapsed || !props.updateAvailable,
    describe: () => false,
    keyboardFocusOnly: true,
  });
  createEffect(
    () => props.updateAvailable === true,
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
    const started = await (props.onReloadApp ?? resetAndReloadApp)();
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
      props.account.role === "owner"
        ? "roster.role.owner"
        : props.account.role === "admin"
          ? "roster.role.admin"
          : "roster.role.member",
    );

  // The Chat this page holds for one Bot. A Bot's Chat exists for as long as
  // the Bot does, so a Chat the page has not read yet is still named by it.
  function chatOf(bot: Bot): Chat | null {
    return chatsByBot().get(bot.id) ?? (props.activeChat?.bot === bot.id ? props.activeChat : null);
  }

  // The owner of a Bot this User does not own, by the name the Space lists. An
  // owner the page cannot name keeps a plain shared mark rather than a made-up
  // name.
  function ownerOf(bot: Bot): string | null {
    if (bot.owner === props.account.id) return null;
    return usersById().get(bot.owner)?.display_name ?? t("roster.shared");
  }

  // The one state a row says, from the client's shared precedence: an unanswered
  // Approval or Question first, then a working Run, then the unread answer, then
  // a Bot that lacks a usable Model, and otherwise no state (the row shows the
  // preview). A waiting approval or credential request in the notification list
  // makes its Chat wait even when the Space's own projection has not caught up yet.
  function stateOf(bot: Bot, chat: Chat | null, entry: AttentionEntry | undefined) {
    const base = (() => {
      if (chat === null) {
        // A Bot with no private Chat can still wait in a Group: the authoritative
        // entry, not the Chat's own status, is what the row reads.
        return botStateOf(entry === undefined ? {} : { waiting: true, detail: entry.detail });
      }
      const status = props.statuses[chat.id] ?? null;
      return botStateOf({
        status,
        waiting:
          entry !== undefined ||
          status === "waiting" ||
          (chat.background ?? []).some((item) => item.status === "waiting"),
        unread: props.unread[chat.id] === true,
        detail: entry?.detail ?? null,
        progress: props.progress[chat.id] ?? null,
      });
    })();
    if (base.text !== null || props.models === undefined || chat?.bot_usable === false) {
      return base;
    }
    const readiness = botModelReadiness(
      bot,
      props.models,
      props.providers ?? [],
      props.allowPersonalProviders,
    );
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
    const count = chat?.background?.length ?? 0;
    if (count === 0) return "";
    return t(count === 1 ? "chat.background.count.one" : "chat.background.count.other", {
      count,
    });
  }

  // What the row says under the Bot's name when no state applies: the latest
  // Message, or what the Chat would say once it holds one.
  function previewOf(bot: Bot, chat: Chat | null): string {
    if (chat === null) return t("roster.start");
    const recorded = props.previews[chat.id];
    if (recorded && "text" in recorded) {
      if (recorded.text) {
        if (locale() === "zh-CN") {
          const code = failureCodeOf(undefined, recorded.text);
          if (code !== null) return plainPreview(t(failureKey(code)));
        }
        return plainPreview(recorded.text);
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
    const raw = props.drafts?.[conversationId];
    if (raw === undefined || raw.trim() === "") return "";
    return plainPreview(raw);
  }

  // When the latest Message landed, as the record wrote the time.
  function timeOf(chat: Chat | null): string | null {
    if (chat === null) return null;
    const recorded = props.previews[chat.id];
    if (!recorded || !("text" in recorded) || recorded.at === undefined) return null;
    return timeOfDay(recorded.at);
  }

  // A workspace view replaces the conversation and owns the selected mark.
  const chatSurfaceActive = () =>
    !props.libraryOpen &&
    !props.boardsOpen &&
    !props.activeBoardId &&
    !props.allTasksOpen &&
    !props.automationsOpen;

  // The account row's Workspace entry owns the selected mark while a Boards,
  // All Tasks, Automations, or Plugins surface is on screen.
  const workspaceOpen = () =>
    props.libraryOpen ||
    props.boardsOpen === true ||
    props.allTasksOpen === true ||
    props.automationsOpen === true;

  function clearPeekTimers() {
    clearTimeout(peekTimer);
    clearTimeout(peekHideTimer);
    peekTimer = undefined;
    peekHideTimer = undefined;
  }

  function closePeek() {
    clearPeekTimers();
    setPeek(null);
  }

  function openPeek(row: HTMLButtonElement) {
    if (props.mobile || peek() === row || !row.isConnected) return;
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
      if (peek()?.parentElement?.contains(active) || peekPanel?.contains(active)) return;
      if (peekPanel?.matches(":hover")) return;
      closePeek();
    }, PEEK_HIDE_MS);
  }

  // A programmatic focus (returning from a menu, or opening a Chat) is not a
  // request to preview: only a reader's own click or Tab is.
  function focusQuiet(element: HTMLElement | null | undefined) {
    if (!element) return;
    suppressPeekFocus = true;
    element.focus();
    queueMicrotask(() => {
      suppressPeekFocus = false;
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

  // Moving to another Chat, or leaving the Chat for a workspace surface, drops
  // the preview at once.
  createEffect(
    () =>
      [
        props.activeChat?.id,
        props.activeGroup?.id,
        workspaceOpen(),
        props.mobile,
        botsById().primaryId,
      ] as const,
    () => closePeek(),
  );

  function chatBotName(chat: Chat): string {
    return chat.bot_name ?? botsById().map.get(chat.bot)?.name ?? t("chat.title");
  }

  function open(bot: Bot, chat: Chat | null, waiting?: AttentionEntry) {
    // A Bot can be waiting for this reader in a Group even if they have never
    // opened a private Chat. Follow the row's request, not a new empty Chat.
    if (waiting?.conversation && isGroup(waiting.conversation) && props.onGroup) {
      props.onGroup(waiting.conversation, waiting);
    } else if (chat === null) props.onStart(bot);
    else props.onChat(chat, waiting);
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
    let longPress: ReturnType<typeof setTimeout> | undefined;
    let pressPoint: { x: number; y: number } | null = null;
    let pressPointer: number | null = null;
    function cancel() {
      if (longPress !== undefined) clearTimeout(longPress);
      longPress = undefined;
      pressPoint = null;
      pressPointer = null;
      if (pendingLongPress?.cancel === cancel) pendingLongPress = null;
    }
    function startLongPress(event: PointerEvent & { currentTarget: HTMLButtonElement }) {
      if (event.pointerType !== "touch" && event.pointerType !== "pen") return;
      if (event.isPrimary === false) {
        cancel();
        return;
      }
      cancel();
      const row = event.currentTarget;
      pressPointer = event.pointerId;
      pressPoint = { x: event.clientX, y: event.clientY };
      pendingLongPress = { row, cancel };
      longPress = setTimeout(() => {
        longPress = undefined;
        pressPoint = null;
        pressPointer = null;
        if (pendingLongPress?.cancel === cancel) pendingLongPress = null;
        longPressTrigger = row;
        longPressMouseDown = row;
        openRowMenu(kind, id(), row, null);
      }, LONG_PRESS_MS);
    }
    function moveLongPress(event: PointerEvent) {
      if (pressPoint === null) return;
      if (
        event.pointerId !== pressPointer ||
        Math.hypot(event.clientX - pressPoint.x, event.clientY - pressPoint.y) > LONG_PRESS_MOVE_PX
      ) {
        cancel();
      }
    }
    return {
      cancel,
      handlers: {
        onClick: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => {
          if (longPressTrigger === event.currentTarget) {
            longPressTrigger = null;
            longPressMouseDown = null;
            event.preventDefault();
            event.stopPropagation();
            return;
          }
          if (rowMenu() !== null) closeRowMenu(false);
          activate();
        },
        onMouseDown: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => {
          if (longPressMouseDown !== event.currentTarget) return;
          longPressMouseDown = null;
          event.preventDefault();
          event.stopPropagation();
        },
        onPointerDown: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => {
          if (longPressTrigger === event.currentTarget) {
            longPressTrigger = null;
            longPressMouseDown = null;
          }
          startLongPress(event);
        },
        onPointerMove: (event: PointerEvent) => moveLongPress(event),
        onPointerUp: cancel,
        onPointerCancel: cancel,
        onPointerLeave: cancel,
        onContextMenu: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => {
          if (shouldYieldToNativeContextMenu(event)) return;
          event.preventDefault();
          openRowMenu(kind, id(), event.currentTarget, {
            x: event.clientX,
            y: event.clientY,
          });
        },
        onKeyDown: (event: KeyboardEvent & { currentTarget: HTMLButtonElement }) => {
          if (!isContextMenuKey(event)) return;
          event.preventDefault();
          openRowMenu(kind, id(), event.currentTarget, null);
        },
      },
    };
  }

  async function toggleBotMute(bot: Bot) {
    const scope: NotificationScope = { kind: "bot", bot: bot.id };
    if (props.notificationBusy(scope)) return;
    setRowMenuError(null);
    const saved = await props.onNotificationMute(scope, !props.notificationMuted(scope));
    if (rowMenu()?.kind !== "bot" || rowMenu()?.id !== bot.id) return;
    if (saved) closeRowMenu();
    else setRowMenuError(t("notify.error"));
  }

  async function toggleGroupMute(group: Group) {
    const scope: NotificationScope = { kind: "group", group: group.id };
    if (props.notificationBusy(scope)) return;
    setRowMenuError(null);
    const saved = await props.onNotificationMute(scope, !props.notificationMuted(scope));
    if (rowMenu()?.kind !== "group" || rowMenu()?.id !== group.id) return;
    if (saved) closeRowMenu();
    else setRowMenuError(t("notify.error"));
  }

  async function toggleBoardMute(board: BoardView) {
    const scope: NotificationScope = { kind: "board", board: board.board };
    if (props.notificationBusy(scope)) return;
    setRowMenuError(null);
    const saved = await props.onNotificationMute(scope, !props.notificationMuted(scope));
    if (rowMenu()?.kind !== "board" || rowMenu()?.id !== board.board) return;
    if (saved) closeRowMenu();
    else setRowMenuError(t("notify.error"));
  }

  async function restoreBoardFromMenu(board: BoardView) {
    if (props.onBoardRestore === undefined || restoringBoard() !== null) return;
    setRowMenuError(null);
    setRestoringBoard(board.board);
    let refused: string | null;
    try {
      refused = await props.onBoardRestore(board);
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
  // A Bot, Group, or Board removed by another client while its row menu is
  // open closes the menu instead of leaving a dead anchor and stranded state.
  createEffect(
    () => {
      const menu = rowMenu();
      if (menu === null) return false;
      if (menu.kind === "board") return boardMenuBoard() === null;
      if (menu.kind === "bot") return !props.bots.some((bot) => bot.id === menu.id);
      return !(props.groups ?? []).some((group) => group.id === menu.id);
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
        props.onBoardSettings?.(board, "share");
        return;
      case "settings":
        closeRowMenu();
        props.onBoardSettings?.(board, "settings");
        return;
      case "info":
        closeRowMenu();
        props.onBoardInfo?.(board);
        return;
      case "mute":
        void toggleBoardMute(board);
        return;
      case "archive":
        closeRowMenu();
        props.onBoardArchive?.(board);
        return;
      case "restore":
        void restoreBoardFromMenu(board);
        return;
      case "delete":
        closeRowMenu();
        props.onBoardDelete?.(board);
        return;
    }
  }

  function nameBot(from: "menu" | "shortcut") {
    props.onNameBot();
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
    props.onNameBot();
    setNewGroupOpen(true);
  }

  function closeNewGroup() {
    setNewGroupOpen(false);
    queueMicrotask(() => newButton?.focus());
  }

  // The New Bot shortcut asks the roster for the form it owns.
  let requestedNewBot = 0;
  createTrackedEffect(() => {
    const request = props.newBotRequest;
    if (request === requestedNewBot) return;
    requestedNewBot = request;
    if (!props.canCreateBot || naming()) return;
    nameBot("shortcut");
  });

  // A row menu names one Chat. Leaving that Chat clears any refusal the menu
  // showed, so the next Bot's menu never opens on the previous Chat's error.
  createEffect(
    () => props.activeChat?.id ?? props.activeGroup?.id ?? null,
    () => {
      setRowMenuError(null);
    },
  );

  onSettled(() => {
    const cancelLongPressElsewhere = (event: PointerEvent) => {
      const target = event.target;
      if (
        longPressTrigger !== null &&
        (!(target instanceof Node) || !longPressTrigger.contains(target))
      ) {
        longPressTrigger = null;
      }
      if (
        longPressMouseDown !== null &&
        (!(target instanceof Node) || !longPressMouseDown.contains(target))
      ) {
        longPressMouseDown = null;
      }
      if (
        pendingLongPress !== null &&
        (!(target instanceof Node) || !pendingLongPress.row.contains(target))
      ) {
        pendingLongPress.cancel();
      }
    };
    document.addEventListener("pointerdown", cancelLongPressElsewhere, true);
    return () => {
      document.removeEventListener("pointerdown", cancelLongPressElsewhere, true);
    };
  });

  return (
    <aside
      id="bot-roster"
      class={`roster${props.collapsed ? " roster--collapsed" : ""}`}
      aria-label={t("roster.list")}
    >
      <header class="roster__head">
        <Show when={props.collapsed}>
          <IconButton
            class="roster__expand"
            icon="columns"
            label={t("roster.expand")}
            size="sm"
            shape="circle"
            variant="quiet"
            onClick={() => props.onExpand?.()}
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
        <Show when={!spaces && props.hostedSpace}>
          {(hosted) => (
            <HostedSpaceChip
              name={hosted().name}
              yourSpacesUrl={hosted().yourSpacesUrl}
              role={roleLabel()}
              onSettings={() => props.onSpaceSettings?.()}
            />
          )}
        </Show>
        <Show when={attentionLabel()}>
          {(label) => (
            <IconButton
              icon="inbox"
              label={label()}
              size="sm"
              shape="circle"
              variant="quiet"
              class="roster__inbox"
              data-attention-inbox
              ariaHasPopup="dialog"
              onClick={() => props.onOpenAttention?.()}
            />
          )}
        </Show>
        <IconButton
          class="roster__search"
          icon="search"
          label={t("search.open")}
          size="sm"
          shape="circle"
          variant="quiet"
          ariaHasPopup="dialog"
          ariaExpanded={Boolean(props.searchOpen)}
          ariaKeyshortcuts="Meta+K Control+K"
          onClick={() => {
            if (props.collapsed) props.onExpand?.();
            props.onSearch();
          }}
        />
        <RosterNewMenu
          canCreateBot={props.canCreateBot}
          modelsLoaded={props.models !== undefined}
          createBotBlockedReason={
            props.models === undefined || props.canCreateBot
              ? undefined
              : t(props.account.is_admin ? "roster.new.blocked.admin" : "roster.new.blocked.member")
          }
          onCreateGroup={props.onCreateGroup ? openNewGroup : undefined}
          onCreateBoard={props.onCreateBoard}
          naming={naming() !== null}
          onNewBot={() => nameBot("menu")}
          onTrigger={(button) => {
            newButton = button;
          }}
          onOpenChange={noteResidentMenu}
        />
      </header>

      {props.homeBanner}

      <nav class="roster__nav" aria-label={t("roster.nav")}>
        <div class="roster__list" ref={list} onScroll={closePeek}>
          <Show
            when={
              props.readFailed &&
              !props.workspaceFailed &&
              (props.bots.length > 0 || (props.groups ?? []).length > 0) &&
              props.activeChat === null &&
              (props.activeGroup ?? null) === null
            }
          >
            <EmptyState
              size="sm"
              align="start"
              live
              class="roster__empty"
              title={t("roster.readFailed")}
              action={
                <Button size="sm" onClick={props.onRetryWorkspace}>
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
                  computers={props.computers}
                  commands={props.commands}
                  defaultPersonalModelLabel={props.defaultPersonalModelLabel}
                  onCreate={(name, computer, picture, instructions, description) =>
                    props.onCreateBot(name, computer, picture, instructions, description)
                  }
                  onCreateFromTemplate={props.onCreateFromTemplate}
                  onOpenComputers={
                    props.onOpenComputers
                      ? () => {
                          setNaming(null);
                          props.onOpenComputers?.();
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
          <div class="roster__entries">
            <Show
              when={props.bots.length > 0}
              fallback={
                (props.groups ?? []).length === 0 && unavailableChats().length === 0 ? (
                  <EmptyState
                    size="sm"
                    align="start"
                    live={Boolean(props.workspaceFailed || props.readFailed)}
                    class="roster__empty"
                    title={
                      props.workspaceFailed || props.readFailed
                        ? t("roster.failed.title")
                        : t("roster.empty.title")
                    }
                    description={
                      props.workspaceFailed || props.readFailed
                        ? t("roster.failed.text")
                        : t("roster.empty.text")
                    }
                    action={
                      props.workspaceFailed || props.readFailed ? (
                        <Button size="sm" onClick={props.onRetryWorkspace}>
                          {t("boot.retry")}
                        </Button>
                      ) : props.onOpenComputers ? (
                        <Button
                          size="sm"
                          variant="primary"
                          data-open-computers
                          onClick={() => props.onOpenComputers?.()}
                        >
                          {t("chat.pairing.action")}
                        </Button>
                      ) : undefined
                    }
                  />
                ) : null
              }
            >
              <For each={props.bots}>
                {(bot) => {
                  const chat = () => chatOf(bot);
                  const entry = () => {
                    const known = chat();
                    const own = known ? attentionByConversation().get(known.id) : undefined;
                    if (own) return own;
                    // A request may wait in a Group this Bot works in. The
                    // authoritative entry's bot names the row, so a Group
                    // Question, credential request, or takeover still marks it.
                    return attentionByBotGroup().get(bot.id);
                  };
                  const state = () => stateOf(bot, chat(), entry());
                  const active = () =>
                    chatSurfaceActive() && chat() !== null && props.activeChat?.id === chat()?.id;
                  const preview = () => previewOf(bot, chat());
                  const draft = () => draftOf(chat()?.id ?? null);
                  const time = () => timeOf(chat());
                  const trailDot = () =>
                    state().mark === "waiting"
                      ? "waiting"
                      : state().mark === "unread"
                        ? "unread"
                        : null;
                  const press = rowPressHandlers(
                    "bot",
                    () => bot.id,
                    () => open(bot, chat(), entry()),
                  );
                  onCleanup(press.cancel);
                  const isPrimary = () => bot.primary === true && bot.owner === props.account.id;
                  const previewHidden = () =>
                    isPrimary() && !(props.mobile && (state().mark === "unread" || draft() !== ""));
                  let primaryRow: HTMLButtonElement | undefined;
                  const [rowEl, setRowEl] = createSignal<HTMLButtonElement>();
                  const peeked = () => isPrimary() && peek() === primaryRow;
                  const collapsedLabel = () =>
                    props.collapsed
                      ? `${bot.name}${ownerOf(bot) ? ` · ${ownerOf(bot)}` : ""}${
                          state().text ? ` · ${state().text}` : ""
                        }`
                      : undefined;
                  const rowTip = useTooltip({
                    content: collapsedLabel,
                    anchor: rowEl,
                    disabled: () => !props.collapsed || peeked(),
                    describe: () => false,
                    keyboardFocusOnly: true,
                  });
                  const peekFocusable = () => [
                    ...(peekPanel?.querySelectorAll<HTMLElement>(
                      "button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), textarea:not([disabled])",
                    ) ?? []),
                  ];
                  const previewPrimary = () => {
                    if (primaryRow && isPrimary() && !active()) openPeek(primaryRow);
                  };
                  onSettled(() => () => {
                    if (primaryRow && untrack(peek) === primaryRow) closePeek();
                  });
                  return (
                    <div
                      class={`roster__item${isPrimary() ? " roster__item--primary" : ""}${peeked() ? " is-peeking" : ""}`}
                      data-bot-item={bot.id}
                      onPointerEnter={(event) => {
                        if (!isPrimary() || props.mobile) return;
                        if (event.pointerType === "touch" || event.pointerType === "pen") return;
                        clearPeekTimers();
                        if (!peeked()) peekTimer = setTimeout(previewPrimary, PEEK_DELAY_MS);
                      }}
                      onPointerLeave={() => {
                        if (isPrimary()) hidePeekSoon();
                      }}
                      onFocusIn={(event) => {
                        // A reverse Tab can land on More first. Do not replace
                        // that button with the preview while it owns focus.
                        if (
                          event.target === primaryRow &&
                          !suppressPeekFocus &&
                          primaryRow?.matches(":focus-visible")
                        )
                          previewPrimary();
                      }}
                      onFocusOut={(event) => {
                        if (!isPrimary()) return;
                        const next = event.relatedTarget;
                        if (
                          next instanceof Node &&
                          (event.currentTarget.contains(next) || peekPanel?.contains(next))
                        )
                          return;
                        closePeek();
                      }}
                    >
                      <button
                        class={`roster__row${isPrimary() ? " roster__row--primary" : ""}${active() ? " is-active" : ""}${chat() !== null && props.unread[chat()!.id] === true && state().mark !== "waiting" ? " is-unread" : ""}${props.notificationMuted({ kind: "bot", bot: bot.id }) ? " is-muted" : ""}`}
                        type="button"
                        ref={(element) => {
                          primaryRow = element;
                          setRowEl(element);
                        }}
                        aria-current={active() ? "page" : undefined}
                        aria-keyshortcuts="ContextMenu Shift+F10"
                        data-bot-row={bot.id}
                        data-unread={
                          chat() !== null && props.unread[chat()!.id] === true ? "true" : undefined
                        }
                        onMouseEnter={rowTip.onMouseEnter}
                        onMouseLeave={rowTip.onMouseLeave}
                        onFocus={rowTip.onFocusIn}
                        onBlur={rowTip.onFocusOut}
                        onClick={press.handlers.onClick}
                        onMouseDown={press.handlers.onMouseDown}
                        onPointerDown={(event) => {
                          rowTip.onPointerDown();
                          press.handlers.onPointerDown(event);
                        }}
                        onPointerMove={press.handlers.onPointerMove}
                        onPointerUp={press.handlers.onPointerUp}
                        onPointerCancel={press.handlers.onPointerCancel}
                        onPointerLeave={press.handlers.onPointerLeave}
                        onContextMenu={press.handlers.onContextMenu}
                        onKeyDown={(event) => {
                          // The preview is portaled to the end of the body, so
                          // Tab from the row steps into it instead of skipping
                          // past the controls only a pointer could otherwise
                          // reach.
                          if (
                            event.key === "Tab" &&
                            !event.shiftKey &&
                            peeked() &&
                            event.target === event.currentTarget
                          ) {
                            const first = peekFocusable()[0];
                            if (first) {
                              event.preventDefault();
                              first.focus();
                              return;
                            }
                          }
                          press.handlers.onKeyDown(event);
                        }}
                      >
                        <span class="roster__avatar">
                          <BotAvatar
                            name={bot.name}
                            size={isPrimary() ? "lg" : "md"}
                            state={state().mark}
                            showDot={isPrimary() || !props.mobile}
                            picture={bot.picture}
                          />
                          <Show when={isPrimary()}>
                            <span class="sr-only" data-primary-bot={bot.id}>
                              {t("roster.primary")}
                            </span>
                          </Show>
                        </span>
                        <span class="roster__text">
                          <span class="roster__top">
                            <span class="roster__name">{bot.name}</span>
                            <Show when={props.notificationMuted({ kind: "bot", bot: bot.id })}>
                              <span
                                class="roster__muted-icon"
                                role="img"
                                aria-label={t("roster.mutedLabel")}
                              >
                                <Icon name="bell-off" size="xs" />
                              </span>
                            </Show>
                            {/* A Bot the reader does not own names its owner, so a
                                shared Bot is not mistaken for one of theirs. The
                                badge stands beside the ellipsised name rather
                                than inside it, so a long name still truncates. */}
                            <Show when={ownerOf(bot)}>
                              {(owner) => (
                                <Badge
                                  class="roster__badge"
                                  note
                                  ariaLabel={t("roster.sharedBy", { name: owner() })}
                                >
                                  {owner()}
                                </Badge>
                              )}
                            </Show>
                            <Show when={!props.mobile}>
                              <Show when={time()}>
                                {(at) => <span class="roster__time">{at()}</span>}
                              </Show>
                            </Show>
                          </span>
                          <Show
                            when={state().mark === "waiting"}
                            fallback={
                              <Show
                                when={draft() !== ""}
                                fallback={
                                  <Show
                                    when={state().text !== null}
                                    fallback={
                                      backgroundLabel(chat()) ? (
                                        <span class="roster__preview">
                                          {backgroundLabel(chat())}
                                        </span>
                                      ) : (
                                        <span
                                          class={
                                            previewHidden()
                                              ? "roster__preview sr-only"
                                              : "roster__preview"
                                          }
                                        >
                                          {preview()}
                                        </span>
                                      )
                                    }
                                  >
                                    <span
                                      class={`roster__state roster__state--${state().mark}`}
                                      data-roster-state={state().mark}
                                    >
                                      {state().text}
                                    </span>
                                  </Show>
                                }
                              >
                                <span
                                  class={
                                    previewHidden() ? "roster__preview sr-only" : "roster__preview"
                                  }
                                >
                                  <span class="roster__draft-prefix" data-roster-draft>
                                    {t("roster.draftPrefix")}
                                  </span>
                                  {draft()}
                                </span>
                              </Show>
                            }
                          >
                            <span
                              class="roster__state roster__state--waiting"
                              data-roster-state="waiting"
                            >
                              {state().text}
                            </span>
                          </Show>
                        </span>
                        <Show when={props.mobile && !isPrimary()}>
                          <Show when={time() || trailDot()}>
                            <span class="roster__trail" data-roster-trail>
                              <Show when={time()}>
                                {(at) => <span class="roster__time">{at()}</span>}
                              </Show>
                              <Show when={trailDot()}>
                                {(kind) => (
                                  <span
                                    class={`roster__dot roster__dot--trail roster__dot--${kind()}`}
                                    data-roster-dot={kind()}
                                    aria-hidden="true"
                                  />
                                )}
                              </Show>
                            </span>
                          </Show>
                        </Show>
                      </button>
                      <Popover
                        anchor={primaryRow}
                        open={peeked()}
                        onClose={(reason) => {
                          if (reason === "escape" && peekPanel?.contains(document.activeElement)) {
                            focusQuiet(primaryRow);
                          }
                          closePeek();
                        }}
                        align="start"
                        minWidth={274}
                        maxWidth={274}
                        role="dialog"
                        label={bot.name}
                        class="roster__peek"
                        panelRef={(element) => {
                          peekPanel = element;
                        }}
                        onKeyDown={(event) => {
                          if (event.key !== "Tab") return;
                          const controls = peekFocusable();
                          const first = controls[0];
                          const last = controls[controls.length - 1];
                          const active = document.activeElement;
                          if (event.shiftKey && active === first) {
                            event.preventDefault();
                            focusQuiet(primaryRow);
                            return;
                          }
                          if (!event.shiftKey && active === last) {
                            event.preventDefault();
                            closePeek();
                            focusQuiet(primaryRow);
                          }
                        }}
                      >
                        <div
                          class="roster__peek-inner"
                          onPointerEnter={cancelPeekHide}
                          onPointerLeave={hidePeekSoon}
                        >
                          <button
                            class="roster__peek-body"
                            type="button"
                            aria-label={t("chat.createdBot.open", { name: bot.name })}
                            onClick={() => {
                              closePeek();
                              // The preview shows the private Chat, even when
                              // the row itself leads to a waiting Group card.
                              open(bot, chat());
                            }}
                          >
                            <span class="roster__peek-head">
                              <span class="roster__peek-avatar">
                                <BotAvatar
                                  name={bot.name}
                                  size="sm"
                                  state={state().mark}
                                  picture={bot.picture}
                                />
                              </span>
                              <span class="roster__peek-name">{bot.name}</span>
                              <Show when={time()}>
                                {(at) => <span class="roster__peek-time">{at()}</span>}
                              </Show>
                            </span>
                            <span class="roster__peek-text">{preview()}</span>
                          </button>
                          <IconButton
                            icon="more"
                            label={t("notify.rowMenu", { name: bot.name })}
                            size="xs"
                            class="roster__row-more roster__peek-more"
                            data-bot-menu={bot.id}
                            ariaHasPopup="menu"
                            ariaExpanded={rowMenuFor("bot", bot.id) !== null}
                            onClick={() => {
                              const row = primaryRow;
                              if (row) openRowMenu("bot", bot.id, row, null);
                            }}
                          />
                        </div>
                      </Popover>
                      <Show when={!peeked() && !props.mobile}>
                        <IconButton
                          icon="more"
                          label={t("notify.rowMenu", { name: bot.name })}
                          size="xs"
                          class="roster__row-more"
                          data-bot-menu={bot.id}
                          ariaHasPopup="menu"
                          ariaExpanded={rowMenuFor("bot", bot.id) !== null}
                          onClick={(event) => {
                            if (rowMenuFor("bot", bot.id) !== null) {
                              closeRowMenu();
                              return;
                            }
                            openRowMenu("bot", bot.id, event.currentTarget, null);
                          }}
                        />
                      </Show>
                      <MenuPanel
                        anchor={rowMenuFor("bot", bot.id)?.anchor}
                        point={rowMenuFor("bot", bot.id)?.point ?? null}
                        open={rowMenuFor("bot", bot.id) !== null}
                        onClose={onRowMenuClose}
                        retainFocusOnSelect
                        align="start"
                        minWidth={200}
                        maxWidth={248}
                        label={t("notify.rowMenu", { name: bot.name })}
                        class={props.mobile ? "roster-sheet" : undefined}
                        panelRef={(element) => {
                          element.id = `bot-menu-${bot.id}`;
                          element.dataset.botMenu = bot.id;
                          element.dataset.botMenuPanel = bot.id;
                        }}
                      >
                        <Show when={props.mobile}>
                          <span class="roster-sheet__head" role="presentation">
                            <BotAvatar name={bot.name} size="sm" picture={bot.picture} />
                            <span class="roster-sheet__name">{bot.name}</span>
                          </span>
                        </Show>
                        <MenuItem
                          icon="gear"
                          label={t(
                            bot.owner === props.account.id
                              ? "roster.menu.details"
                              : "roster.menu.viewDetails",
                          )}
                          ariaLabel={t(
                            bot.owner === props.account.id
                              ? "roster.menu.detailsFor"
                              : "roster.menu.detailsFor",
                            { name: bot.name },
                          )}
                          onSelect={() => {
                            closeRowMenu();
                            props.onDetails(bot);
                          }}
                        />
                        <Show when={chat() !== null && props.onMarkUnread !== undefined}>
                          <MenuItem
                            icon="message"
                            label={
                              props.unread[chat()!.id] === true
                                ? t("roster.menu.markRead")
                                : t("roster.menu.markUnread")
                            }
                            data-unread-action={bot.id}
                            onSelect={() => {
                              const target = chat();
                              if (!target) return;
                              props.onMarkUnread?.(target.id, props.unread[target.id] !== true);
                              closeRowMenu();
                            }}
                          />
                        </Show>
                        <MenuItem
                          icon="bell"
                          label={
                            props.notificationMuted({ kind: "bot", bot: bot.id })
                              ? t("notify.bot.unmute", { name: bot.name })
                              : t("notify.bot.mute", { name: bot.name })
                          }
                          data-mute-action={bot.id}
                          ariaDisabled={props.notificationBusy({ kind: "bot", bot: bot.id })}
                          onSelect={() => {
                            if (props.notificationBusy({ kind: "bot", bot: bot.id })) return;
                            void toggleBotMute(bot);
                          }}
                        />
                        <Show when={rowMenuError()}>
                          <p class="field__error" role="alert">
                            {rowMenuError()}
                          </p>
                        </Show>
                        <Show when={bot.owner === props.account.id && bot.primary !== true}>
                          <MenuSeparator />
                          <MenuItem
                            icon="trash"
                            danger
                            label={t("roster.menu.delete", { name: bot.name })}
                            data-delete-action={bot.id}
                            onSelect={() => {
                              closeRowMenu();
                              props.onDelete(bot);
                            }}
                          />
                        </Show>
                      </MenuPanel>
                      <TooltipPopover
                        anchor={rowEl()}
                        open={rowTip.open()}
                        tooltipId={rowTip.tooltipId}
                        content={collapsedLabel()}
                        onClose={rowTip.hide}
                      />
                    </div>
                  );
                }}
              </For>
            </Show>
            <For each={unavailableChats()}>
              {(chat) => {
                const active = () => chatSurfaceActive() && props.activeChat?.id === chat.id;
                const name = () => chatBotName(chat);
                return (
                  <div class="roster__item" data-chat-item={chat.id}>
                    <button
                      class={`roster__row${active() ? " is-active" : ""}`}
                      type="button"
                      aria-current={active() ? "page" : undefined}
                      data-chat-row={chat.id}
                      onClick={() => props.onChat(chat)}
                    >
                      <span class="roster__avatar">
                        <BotAvatar name={name()} picture={chat.bot_picture} />
                      </span>
                      <span class="roster__text">
                        <span class="roster__top">
                          <span class="roster__name">{name()}</span>
                          <Show when={timeOf(chat)}>
                            {(at) => <span class="roster__time">{at()}</span>}
                          </Show>
                        </span>
                        <span class="roster__state">{t("roster.noLongerAvailable")}</span>
                      </span>
                    </button>
                  </div>
                );
              }}
            </For>
            <Show when={(props.groups ?? []).length > 0}>
              <Show when={props.bots.length > 0 || hasArchivedGroups()}>
                <div class="roster__groups-head">
                  <h2 class="roster__group-heading">{t("roster.groups")}</h2>
                  <Show when={hasArchivedGroups() && !props.collapsed}>
                    <SegmentedControl<"active" | "archived">
                      label={t("roster.groups")}
                      value={showArchivedGroups() ? "archived" : "active"}
                      items={[
                        { value: "active", label: t("boards.active") },
                        { value: "archived", label: t("boards.archived") },
                      ]}
                      onChange={(next) => setShowArchivedGroups(next === "archived")}
                    />
                  </Show>
                </div>
              </Show>
              <Show
                when={visibleGroups().length > 0}
                fallback={
                  <Show when={!props.collapsed && hasArchivedGroups() && !showArchivedGroups()}>
                    <p class="roster__boards-empty">{t("group.archived.activeEmpty")}</p>
                  </Show>
                }
              >
                <For each={visibleGroups()}>
                  {(group) => {
                    const entry = () => attentionByConversation().get(group.id);
                    const press = rowPressHandlers(
                      "group",
                      () => group.id,
                      () => props.onGroup?.(group, entry()),
                    );
                    onCleanup(press.cancel);
                    const menu = () => rowMenuFor("group", group.id);
                    const scope = (): NotificationScope => ({ kind: "group", group: group.id });
                    return (
                      <div class="roster__item" data-group-item={group.id}>
                        <GroupRow
                          group={group}
                          collapsed={props.collapsed}
                          account={props.account}
                          soloLocal={props.soloLocal}
                          bots={props.bots}
                          users={props.users ?? []}
                          active={chatSurfaceActive() && props.activeGroup?.id === group.id}
                          status={props.groupStatuses?.[group.id] ?? "idle"}
                          progress={props.groupProgress?.[group.id]}
                          preview={props.previews[group.id]}
                          relevantPreview={props.relevantPreviews?.[group.id]}
                          hasMention={props.mentionUnread?.[group.id] === true}
                          muted={props.notificationMuted(scope())}
                          unread={props.unread[group.id] === true}
                          waitingOn={props.groupWaitingOn?.(group)}
                          onOpen={() => props.onGroup?.(group, entry())}
                          triggers={press.handlers}
                          mobile={props.mobile}
                          draft={draftOf(group.id)}
                        />
                        <Show when={!props.mobile}>
                          <IconButton
                            icon="more"
                            label={t("group.more", { name: group.name })}
                            size="xs"
                            class="roster__row-more"
                            data-group-menu={group.id}
                            ariaHasPopup="menu"
                            ariaExpanded={menu() !== null}
                            onClick={(event) => {
                              if (menu() !== null) {
                                closeRowMenu();
                                return;
                              }
                              openRowMenu("group", group.id, event.currentTarget, null);
                            }}
                          />
                        </Show>
                        <MenuPanel
                          anchor={menu()?.anchor}
                          point={menu()?.point ?? null}
                          open={menu() !== null}
                          onClose={onRowMenuClose}
                          retainFocusOnSelect
                          align="start"
                          minWidth={200}
                          maxWidth={248}
                          label={t("group.more", { name: group.name })}
                          class={props.mobile ? "roster-sheet" : undefined}
                          panelRef={(element) => {
                            element.dataset.groupMenu = group.id;
                            element.dataset.groupMenuPanel = group.id;
                          }}
                        >
                          <Show when={props.mobile}>
                            <span class="roster-sheet__head" role="presentation">
                              <MemberPictures
                                group={group}
                                bots={props.bots}
                                users={props.users ?? []}
                                size="sm"
                              />
                              <span class="roster-sheet__name">{group.name}</span>
                            </span>
                          </Show>
                          <Show when={canManageGroup(group, props.account)}>
                            <MenuItem
                              icon="gear"
                              label={t("group.settings.open")}
                              data-group-settings={group.id}
                              onSelect={() => {
                                closeRowMenu();
                                props.onGroupSettings?.(group);
                              }}
                            />
                            <MenuItem
                              icon={group.archived === true ? "repeat" : "inbox"}
                              label={
                                group.archived === true
                                  ? t("group.archived.restore")
                                  : t("group.archive.action")
                              }
                              data-group-archive={group.id}
                              ariaDisabled={restoringGroup() === group.id}
                              onSelect={() => {
                                if (group.archived === true) {
                                  void restoreGroupFromMenu(group);
                                } else {
                                  closeRowMenu();
                                  props.onGroupAction?.(group, "archive");
                                }
                              }}
                            />
                          </Show>
                          <Show when={props.onMarkUnread !== undefined}>
                            <MenuItem
                              icon="message"
                              label={
                                props.unread[group.id] === true
                                  ? t("roster.menu.markRead")
                                  : t("roster.menu.markUnread")
                              }
                              data-group-unread={group.id}
                              onSelect={() => {
                                props.onMarkUnread?.(group.id, props.unread[group.id] !== true);
                                closeRowMenu();
                              }}
                            />
                          </Show>
                          <MenuItem
                            icon="bell"
                            label={
                              props.notificationMuted(scope())
                                ? t("notify.group.unmute", { name: group.name })
                                : t("notify.group.mute", { name: group.name })
                            }
                            data-group-mute={group.id}
                            ariaDisabled={props.notificationBusy(scope())}
                            onSelect={() => void toggleGroupMute(group)}
                          />
                          <Show when={rowMenuError()}>
                            <p class="field__error" role="alert">
                              {rowMenuError()}
                            </p>
                          </Show>
                          <Show
                            when={group.owner === props.account.id || group.everyone === undefined}
                          >
                            <MenuSeparator />
                            <Show when={group.owner === props.account.id}>
                              <MenuItem
                                icon="trash"
                                danger
                                label={t("group.delete.action")}
                                data-group-delete={group.id}
                                onSelect={() => {
                                  closeRowMenu();
                                  props.onGroupAction?.(group, "delete");
                                }}
                              />
                            </Show>
                            <Show when={group.owner !== props.account.id}>
                              <MenuItem
                                icon="arrow-right"
                                danger
                                label={t("group.leave.action")}
                                data-group-leave={group.id}
                                onSelect={() => {
                                  closeRowMenu();
                                  props.onGroupAction?.(group, "leave");
                                }}
                              />
                            </Show>
                          </Show>
                        </MenuPanel>
                      </div>
                    );
                  }}
                </For>
              </Show>
            </Show>
            <RosterBoardsSection
              boards={props.boards}
              unread={props.unread}
              waiting={boardWaiting()}
              muted={(board) => props.notificationMuted({ kind: "board", board: board.board })}
              archivedBoards={props.archivedBoards}
              boardSummaries={props.boardSummaries}
              activeBoardId={props.activeBoardId}
              onBoard={(board) => {
                if (rowMenu() !== null) closeRowMenu(false);
                props.onBoard?.(board);
              }}
              showArchived={showArchivedBoards()}
              onShowArchived={setShowArchivedBoards}
              mobile={props.mobile}
              onOpenMenu={(board, anchor, point) =>
                openRowMenu("board", board.board, anchor, point)
              }
              onCloseMenu={() => closeRowMenu()}
              menuOpen={(board) => rowMenuFor("board", board.board) !== null}
            />
          </div>
        </div>
      </nav>

      <MenuPanel
        anchor={rowMenu()?.kind === "board" ? rowMenu()?.anchor : undefined}
        point={rowMenu()?.kind === "board" ? (rowMenu()?.point ?? null) : null}
        open={rowMenu()?.kind === "board" && boardMenuBoard() !== null}
        onClose={onRowMenuClose}
        retainFocusOnSelect
        align="start"
        minWidth={200}
        maxWidth={248}
        label={t("boards.more", { name: boardMenuBoard()?.name ?? "" })}
        class={props.mobile ? "roster-sheet" : undefined}
        panelRef={(element) => {
          boardMenuPanel = element;
          const menu = rowMenu();
          if (menu?.kind === "board") {
            element.dataset.boardMenu = menu.id;
            element.dataset.boardMenuPanel = menu.id;
          }
        }}
      >
        <Show when={props.mobile && boardMenuBoard()}>
          {(board) => (
            <span class="roster-sheet__head" role="presentation">
              <Icon name="columns" size="sm" />
              <span class="roster-sheet__name">{board().name}</span>
            </span>
          )}
        </Show>
        <Show when={boardMenuBoard()}>
          {(board) => (
            <For
              keyed={false}
              each={boardMenuItems({
                board: board(),
                account: props.account,
                soloLocal: props.soloLocal,
                muted: props.notificationMuted({ kind: "board", board: board().board }),
                muteBusy: props.notificationBusy({ kind: "board", board: board().board }),
                actionBusy: restoringBoard() === board().board,
              })}
            >
              {(item) => (
                <>
                  <Show when={item().separatorBefore}>
                    <MenuSeparator />
                  </Show>
                  <MenuItem
                    icon={item().icon}
                    label={item().label}
                    danger={item().danger}
                    ariaDisabled={item().disabled}
                    data-board-action={item().action}
                    onSelect={() => runBoardMenuAction(board(), item().action)}
                  />
                </>
              )}
            </For>
          )}
        </Show>
        <Show when={rowMenuError()}>
          <p class="field__error" role="alert">
            {rowMenuError()}
          </p>
        </Show>
      </MenuPanel>

      <Show when={props.updateAvailable}>
        <div class="roster__update" data-roster-update>
          <Show
            when={!props.collapsed}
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
          accountName={props.account.display_name}
          role={roleLabel()}
          soloLocal={props.soloLocal}
          lockedOutIfSignedOut={props.lockedOutIfSignedOut}
          consoleLinks={props.consoleLinks}
          deployment={props.deployment}
          onSettings={props.onSettings}
          onOpenNotifications={props.onOpenNotifications}
          onOpenConnect={props.onOpenConnect}
          onOpenRemoteAccess={props.onOpenRemoteAccess}
          onOpenGetApps={() => setAppsOpen(true)}
          onSignOut={props.onSignOut}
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
        <RosterAppsMenu
          boardsOpen={props.boardsOpen === true}
          allTasksOpen={props.allTasksOpen === true}
          automationsOpen={props.automationsOpen === true}
          libraryOpen={props.libraryOpen}
          onBoards={props.onBoards}
          onAllTasks={props.onAllTasks}
          onAutomations={props.onAutomations}
          onPlugins={props.onPlugins}
          onOpenChange={noteResidentMenu}
        />
      </footer>
      <Show when={appsOpen() ? props.deployment : null}>
        {(deployment) => (
          <Loading fallback={null}>
            <GetAppsDialog
              deployment={deployment()}
              downloads={appDownloads()}
              location={pageLocation()}
              env={clientEnv}
              onOpenNotifications={jumpFromApps(props.onOpenNotifications)}
              onOpenConnect={jumpFromApps(props.onOpenConnect)}
              onOpenRemoteAccess={jumpFromApps(props.onOpenRemoteAccess)}
              onClose={() => setAppsOpen(false)}
            />
          </Loading>
        )}
      </Show>
      <Show when={newGroupOpen()}>
        <NewGroupSheet
          account={props.account}
          soloLocal={props.soloLocal}
          users={props.users ?? []}
          bots={props.bots}
          computers={props.computers}
          onCreate={(name, users, bots, isPublic, description) =>
            props.onCreateGroup?.(name, users, bots, isPublic, description) ??
            Promise.resolve(t("error.generic"))
          }
          onClose={closeNewGroup}
        />
      </Show>
    </aside>
  );
}
