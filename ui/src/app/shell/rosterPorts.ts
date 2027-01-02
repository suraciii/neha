// The Roster's ports. The app shell assembles these from its stores, the route,
// and the navigation actions; the roster reads every changing value through an
// accessor (or a store proxy), so a copied value would freeze. Stable callbacks
// and the command transport stay plain values.
import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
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

// The records the roster draws: Bots, Chats, Groups, Boards, the Space's
// catalogs, and what each row says about its Conversation.
export interface RosterDataPort {
  bots: Accessor<Bot[]>;
  users: Accessor<User[] | undefined>;
  chats: Accessor<Chat[]>;
  groups: Accessor<Group[] | undefined>;
  previews: Accessor<Record<string, Preview>>;
  drafts: Accessor<Record<string, string> | undefined>;
  statuses: Accessor<Record<string, ChatStatus>>;
  // Offline or disconnected long enough that live work must not be claimed.
  connectionUncertain?: Accessor<boolean>;
  progress: Accessor<Record<string, WorkProgressCount>>;
  groupStatuses: Accessor<Record<string, ChatStatus> | undefined>;
  groupProgress: Accessor<Record<string, WorkProgressCount> | undefined>;
  unread: Accessor<Record<string, boolean>>;
  mentionUnread: Accessor<Record<string, boolean> | undefined>;
  relevantPreviews: Accessor<Record<string, RelevantPreview> | undefined>;
  attention: Accessor<AttentionEntry[]>;
  // The authoritative attention_list waiting count, when the Space supplies it.
  waitingRequests?: Accessor<number | undefined>;
  // Soft summons and blocked/failed Task requests the Space named for the User.
  attentionSummons?: Accessor<SummonAttentionItem[]>;
  attentionTaskRequests?: Accessor<TaskRequestAttentionItem[]>;
  computerUpdates: Accessor<ComputerUpdateNotice[] | undefined>;
  attentionGroups: Accessor<AttentionGroups | undefined>;
  workspaceFailed: Accessor<boolean>;
  readFailed: Accessor<boolean>;
  boards: Accessor<BoardView[] | undefined>;
  archivedBoards: Accessor<BoardView[] | undefined>;
  boardSummaries: Accessor<Record<string, { working: boolean; openCount: number }> | undefined>;
  computers: Accessor<Computer[]>;
  models: Accessor<Model[] | undefined>;
  providers: Accessor<Provider[] | undefined>;
  deploymentCredit: Accessor<AccountCreditSummary | null | undefined>;
  allowPersonalProviders: Accessor<boolean | undefined>;
  canCreateBot: Accessor<boolean>;
  defaultPersonalModelLabel: Accessor<string | undefined>;
  commands: Accessor<Commands | undefined>;
  soloLocal: Accessor<boolean | undefined>;
}

// Which row reads as the one open. The conversation accessors are empty while
// a non-conversation surface (a Board or All Tasks) is on screen.
export interface RosterSelectionPort {
  activeChat: Accessor<Chat | null>;
  activeGroup: Accessor<Group | null | undefined>;
  activeBoardId: Accessor<string | null | undefined>;
  searchOpen: Accessor<boolean>;
}

// The row and form writes the roster performs.
export interface RosterActionsPort {
  onRetryWorkspace: () => void;
  onMarkUnread?: (conversationId: string, unread: boolean) => void;
  onCreateBoard?: () => void;
  onCreateBot: (
    name: string,
    computer?: string,
    picture?: BotPicture,
    instructions?: string,
    description?: string,
  ) => Promise<string | null>;
  onCreateFromTemplate?: (
    file: string,
    name: string,
    computer?: string,
    plugins?: string[],
  ) => Promise<string | null>;
  onTemplatePreview?: (preview: import("@/pages/chat").BotTemplatePreviewResult) => void;
  onDetails: (bot: Bot) => void;
  onDelete: (bot: Bot) => void;
  onChat: (chat: Chat, waiting?: AttentionEntry) => void;
  onGroup?: (group: Group, waiting?: AttentionEntry) => void;
  onCreateGroup?: (
    name: string,
    users: string[],
    bots: string[],
    isPublic: boolean,
    description?: string,
  ) => Promise<string | null>;
  onGroupSettings?: (group: Group) => void;
  onGroupAction?: (group: Group, action: GroupAction) => void;
  onGroupRestore?: (group: Group) => Promise<string | null>;
  onStart: (bot: Bot) => void;
  // Opens the Bot's private Chat with its real Composer focused.
  onWrite?: (bot: Bot) => void;
  onNameBot: () => void;
  onBoard?: (board: BoardView) => void;
  onBoardSettings?: (board: BoardView, tab: "settings" | "share") => void;
  onBoardInfo?: (board: BoardView) => void;
  onBoardArchive?: (board: BoardView) => void;
  onBoardRestore?: (board: BoardView) => Promise<string | null>;
  onBoardDelete?: (board: BoardView) => void;
}

// The shell navigation the roster offers: Search, Settings, and the account
// menu's destinations.
export interface RosterNavPort {
  onSearch: () => void;
  onOpenAttention?: () => void;
  onSettings: () => void;
  onOpenAccountSettings?: () => void;
  onOpenModelsSettings?: () => void;
  onOpenPersonalModelsSettings?: () => void;
  onOpenNotifications?: () => void;
  onOpenConnect?: () => void;
  onOpenRemoteAccess?: () => void;
  onOpenComputers?: () => void;
  onSpaceSettings?: () => void;
  onSignOut: () => void;
}

// The shell chrome the roster's head and foot draw: the account, viewport and
// fold state, the desktop/console links, and the 3-method notifications port.
export interface RosterChromePort {
  account: Accessor<Account>;
  lockedOutIfSignedOut: Accessor<boolean | undefined>;
  mobile: Accessor<boolean>;
  collapsed: Accessor<boolean | undefined>;
  onExpand?: () => void;
  homeBanner: Accessor<JSX.Element | undefined>;
  hostedSpace: Accessor<{ name: string | null; yourSpacesUrl: string } | null | undefined>;
  consoleLinks: Accessor<ConsoleLinks | null | undefined>;
  deployment: Accessor<DeploymentConfig | null | undefined>;
  updateAvailable: Accessor<boolean | undefined>;
  onReloadApp?: () => Promise<boolean>;
  newBotRequest: Accessor<number>;
  notifications: {
    busy: (scope: NotificationScope) => boolean;
    muted: (scope: NotificationScope) => boolean;
    change: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  };
}

export interface RosterPorts {
  data: RosterDataPort;
  selection: RosterSelectionPort;
  actions: RosterActionsPort;
  nav: RosterNavPort;
  chrome: RosterChromePort;
}
