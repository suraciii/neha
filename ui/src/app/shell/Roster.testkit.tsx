// Test-only flat-props adapter for the Roster's grouped ports. The Roster's
// direct tests still describe their fixture as one flat record; this adapter
// turns each field into the port accessor the component now reads.
import type { JSX } from "@solidjs/web";
import type { GroupAction } from "@/pages/chat";
import type {
  Account,
  AccountCreditSummary,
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
  Preview,
  Provider,
  RelevantPreview,
  SummonAttentionItem,
  TaskRequestAttentionItem,
  User,
} from "@/shared/api";
import type { WorkProgressCount } from "@/shared/lib/chat";
import type { AttentionGroups } from "@/shared/lib/domain";
import type { ConsoleLinks } from "./consoleLinks";
import Roster from "./Roster";
import type { RosterPorts } from "./rosterPorts";

export interface FlatRosterProps {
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
  // Offline or disconnected long enough that live work must not be claimed.
  connectionUncertain?: boolean;
  // A shell-owned note above the list, such as the home-screen hint a phone
  // gets after its first browser connect.
  homeBanner?: JSX.Element;
  // How many entries of each working Chat's plan are done, when the page knows
  // the plan.
  progress: Record<string, WorkProgressCount>;
  groupStatuses?: Record<string, ChatStatus>;
  groupProgress?: Record<string, WorkProgressCount>;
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
  // The authoritative attention_list waiting count, when the caller has it.
  waitingRequests?: number;
  // Soft summons and blocked/failed Task requests the Space named for the User.
  attentionSummons?: SummonAttentionItem[];
  attentionTaskRequests?: TaskRequestAttentionItem[];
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
  // The readable Boards, so the roster lists them beside Chats and Groups.
  boards?: BoardView[];
  archivedBoards?: BoardView[];
  // Per-Board working state and open Task count for Roster rows.
  boardSummaries?: Record<string, { working: boolean; openCount: number }>;
  // The Board on screen, so its row reads as the one open.
  activeBoardId?: string | null;
  onCreateBoard?: () => void;
  // The Computers a new Bot may work on.
  computers: Computer[];
  // The Space's Models and Providers once the workspace read has landed, so a
  // row whose Bot has no usable Model shows a quiet readiness line instead of a
  // normal preview. Omitted while the workspace is still opening.
  models?: Model[];
  providers?: Provider[];
  // The Account's Deployment credit status from the shared workspace snapshot,
  // so blocked paid Deployment Models match the Chat readiness state while Free
  // Deployment Models stay ready at zero credits.
  deploymentCredit?: AccountCreditSummary | null;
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
  onTemplatePreview?: (preview: import("@/pages/chat").BotTemplatePreviewResult) => void;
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
  // Opens the Bot's private Chat with the real Composer focused.
  onWrite?: (bot: Bot) => void;
  // Reads the Computers the roster's forms describe, before they offer them.
  onNameBot: () => void;
  // Opens the search surface over the client.
  onSearch: () => void;
  // Whether the search surface is open, so the entry reads as the one open.
  searchOpen: boolean;
  // How many times the New Bot shortcut asked for the form. The roster owns
  // the form, so the shortcut only counts requests.
  newBotRequest: number;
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
  onSettings: () => void;
  onOpenAccountSettings?: () => void;
  // Opens Settings → Models, or its Personal Models scope.
  onOpenModelsSettings?: () => void;
  onOpenPersonalModelsSettings?: () => void;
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

export function rosterPorts(props: FlatRosterProps): RosterPorts {
  // Optional callbacks keep their absence: the roster offers the menu items
  // and entry points they gate only when the shell supplies them.
  const onCreateGroup = props.onCreateGroup;
  const onGroup = props.onGroup;
  const onGroupSettings = props.onGroupSettings;
  const onGroupAction = props.onGroupAction;
  const onGroupRestore = props.onGroupRestore;
  const onBoard = props.onBoard;
  const onBoardSettings = props.onBoardSettings;
  const onBoardInfo = props.onBoardInfo;
  const onBoardArchive = props.onBoardArchive;
  const onBoardRestore = props.onBoardRestore;
  const onBoardDelete = props.onBoardDelete;
  const onExpand = props.onExpand;
  return {
    data: {
      bots: () => props.bots,
      users: () => props.users,
      chats: () => props.chats,
      groups: () => props.groups,
      previews: () => props.previews,
      drafts: () => props.drafts,
      statuses: () => props.statuses,
      connectionUncertain:
        props.connectionUncertain === undefined
          ? undefined
          : () => props.connectionUncertain === true,
      progress: () => props.progress,
      groupStatuses: () => props.groupStatuses,
      groupProgress: () => props.groupProgress,
      unread: () => props.unread,
      mentionUnread: () => props.mentionUnread,
      relevantPreviews: () => props.relevantPreviews,
      attention: () => props.attention,
      attentionSummons:
        props.attentionSummons === undefined ? undefined : () => props.attentionSummons ?? [],
      attentionTaskRequests:
        props.attentionTaskRequests === undefined
          ? undefined
          : () => props.attentionTaskRequests ?? [],
      waitingRequests: () => props.waitingRequests,
      computerUpdates: () => props.computerUpdates,
      attentionGroups: () => props.attentionGroups,
      workspaceFailed: () => props.workspaceFailed,
      readFailed: () => props.readFailed,
      boards: () => props.boards,
      archivedBoards: () => props.archivedBoards,
      boardSummaries: () => props.boardSummaries,
      computers: () => props.computers,
      models: () => props.models,
      providers: () => props.providers,
      deploymentCredit: () => props.deploymentCredit,
      allowPersonalProviders: () => props.allowPersonalProviders,
      canCreateBot: () => props.canCreateBot,
      defaultPersonalModelLabel: () => props.defaultPersonalModelLabel,
      commands: () => props.commands,
      soloLocal: () => props.soloLocal,
    },
    selection: {
      activeChat: () => props.activeChat,
      activeGroup: () => props.activeGroup,
      activeBoardId: () => props.activeBoardId,
      searchOpen: () => props.searchOpen,
    },
    actions: {
      onRetryWorkspace: () => props.onRetryWorkspace(),
      onMarkUnread: props.onMarkUnread,
      onCreateBoard: props.onCreateBoard,
      onCreateBot: (name, computer, picture, instructions, description) =>
        props.onCreateBot(name, computer, picture, instructions, description),
      onCreateFromTemplate: props.onCreateFromTemplate,
      onTemplatePreview: props.onTemplatePreview,
      onDetails: (bot) => props.onDetails(bot),
      onDelete: (bot) => props.onDelete(bot),
      onChat: (chat, waiting) => props.onChat(chat, waiting),
      onGroup: onGroup ? (group, waiting) => onGroup(group, waiting) : undefined,
      onCreateGroup: onCreateGroup
        ? (name, users, bots, isPublic, description) =>
            onCreateGroup(name, users, bots, isPublic, description)
        : undefined,
      onGroupSettings: onGroupSettings ? (group) => onGroupSettings(group) : undefined,
      onGroupAction: onGroupAction ? (group, action) => onGroupAction(group, action) : undefined,
      onGroupRestore: onGroupRestore ? (group) => onGroupRestore(group) : undefined,
      onStart: (bot) => props.onStart(bot),
      onWrite: props.onWrite,
      onNameBot: () => props.onNameBot(),
      onBoard: onBoard ? (board) => onBoard(board) : undefined,
      onBoardSettings: onBoardSettings ? (board, tab) => onBoardSettings(board, tab) : undefined,
      onBoardInfo: onBoardInfo ? (board) => onBoardInfo(board) : undefined,
      onBoardArchive: onBoardArchive ? (board) => onBoardArchive(board) : undefined,
      onBoardRestore: onBoardRestore ? (board) => onBoardRestore(board) : undefined,
      onBoardDelete: onBoardDelete ? (board) => onBoardDelete(board) : undefined,
    },
    nav: {
      onSearch: () => props.onSearch(),
      onOpenAttention: props.onOpenAttention,
      onSettings: () => props.onSettings(),
      onOpenAccountSettings: props.onOpenAccountSettings,
      onOpenModelsSettings: props.onOpenModelsSettings,
      onOpenPersonalModelsSettings: props.onOpenPersonalModelsSettings,
      onOpenNotifications: props.onOpenNotifications,
      onOpenConnect: props.onOpenConnect,
      onOpenRemoteAccess: props.onOpenRemoteAccess,
      onOpenComputers: props.onOpenComputers,
      onSpaceSettings: props.onSpaceSettings,
      onSignOut: () => props.onSignOut(),
    },
    chrome: {
      account: () => props.account,
      lockedOutIfSignedOut: () => props.lockedOutIfSignedOut,
      mobile: () => props.mobile,
      collapsed: () => props.collapsed,
      onExpand,
      homeBanner: () => props.homeBanner,
      hostedSpace: () => props.hostedSpace,
      consoleLinks: () => props.consoleLinks,
      deployment: () => props.deployment,
      updateAvailable: () => props.updateAvailable,
      onReloadApp: props.onReloadApp,
      newBotRequest: () => props.newBotRequest,
      notifications: {
        busy: (scope) => props.notificationBusy(scope),
        muted: (scope) => props.notificationMuted(scope),
        change: (scope, muted) => props.onNotificationMute(scope, muted),
      },
    },
  };
}

export default function FlatRoster(props: FlatRosterProps) {
  return <Roster {...rosterPorts(props)} />;
}
