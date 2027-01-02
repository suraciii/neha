import type { Accessor } from "solid-js";
import type {
  Account,
  Approval,
  ApprovalAudienceView,
  AttentionEntry,
  BoardTaskOutcome,
  BoardView,
  Bot,
  BotActiveRunsResult,
  BotTemplateStatusResult,
  CatalogVendor,
  Chat,
  ChatStatus,
  Commands,
  Computer,
  ComputerCapability,
  FileSummary,
  Group,
  GroupApproval,
  GroupPrincipal,
  GroupRole,
  InFlightMode,
  Message,
  MessageRoute,
  Model,
  NotificationScope,
  OutgoingDraftValues,
  Provider,
  ProviderScope,
  QuestionDecision,
  QuestionView,
  QuotaStatusResult,
  RunActivity,
  RunProgress,
  RunWait,
  SendOptions,
  SendOutcome,
  SpaceSettings,
  SummonAttentionItem,
  TaskRequestAttentionItem,
  ThinkingLevel,
  ThreadSummary,
  UnreadThreadSummary,
  User,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import type { AttentionSheetTarget } from "@/shared/lib/domain";
import type { ActionTarget } from "@/shared/lib/navigation";
import type { CredentialActionOutcome, CredentialSubmission } from "@/shared/lib/vault";
import type {
  QuestionDraft,
  TaskOpenWaitFocus,
  TaskRefCardReference,
} from "@/widgets/answer-cards";
import type {
  CustomProviderInput,
  ProviderConnectFormProps,
  ProviderConnectInput,
} from "@/widgets/provider-connect";
import type { BotTemplateCardReference, BotTemplateCardStatus } from "../../model/botTemplate";
import type { ChatQuote } from "../../model/chatQuote";
import type { GroupMembersRequest } from "../../model/groupView";
import type { ChatLocateRequest } from "../../model/libraryOrigin";
import type { ScreenState } from "../../model/screen";
import type { ConversationLoadState } from "../../model/store";
import type { DigestCardView, DirectInspectTarget } from "../../model/surface";
import type { ThreadCache } from "../../model/threadCache";
import type { BackgroundWorkItem } from "../../model/workStop";
import type { GroupAction } from "../GroupActionDialog";

// The Chat page's view ports. ChatPage assembles these from its surface and
// the shell; the view reads every changing value through an accessor (or the
// standing store proxy), so a copied value would freeze. Stable callbacks and
// the command transport stay plain values.

// One mounted Conversation's live record, run state, drafts, and the writes
// that act on it. A Group Thread overrides this port for its own Messages,
// Cards, status, and send path, so the stream and composer read the Thread
// through the same shape.
export interface ChatSessionPort {
  // The Conversation this mounted view belongs to. The timeline resets its
  // landing and follow state when this identity changes.
  conversationId: Accessor<string>;
  // The runtime-owned snapshots of visited Group Threads and Group workspace
  // lists. Absent in isolated view tests that do not exercise the cache.
  threadCache?: ThreadCache;
  // The visual load state of the open Conversation: loading, failed (with its
  // retry), or ready. Only `ready` may render the empty Chat welcome.
  conversationLoadState: Accessor<ConversationLoadState>;
  // The first authoritative Message and Card read has landed (compatibility
  // boolean for `conversationLoadState === "ready"`).
  conversationLoaded: Accessor<boolean>;
  // A background read is refreshing the open Conversation behind its content.
  conversationRevalidating: Accessor<boolean>;
  // Whether the open Conversation's auxiliary reads (Files, approvals,
  // credentials, Questions, Bot/Group details) have all settled.
  conversationAuxSettled?: Accessor<boolean>;
  // The last background refresh failed while the cached content stayed shown.
  conversationRefreshFailed?: Accessor<boolean>;
  // A user-initiated background refresh retry is in flight.
  conversationRefreshRetrying?: Accessor<boolean>;
  // Retries the background refresh for the open Conversation.
  onRetryConversationRefresh?: () => Promise<void>;
  // Whether older Messages exist before the oldest loaded Message in this view.
  hasEarlierMessages: Accessor<boolean | undefined>;
  // Messages a deep link prepended ahead of the loaded page; single-Chat
  // document grouping stays broken after them until another Conversation opens.
  detachedMessageIds: Accessor<readonly string[] | undefined>;
  // True while an older page of Messages is loading.
  loadingEarlierMessages: Accessor<boolean | undefined>;
  // Fetches and prepends the next older page of Messages.
  onLoadEarlierMessages: Accessor<(() => Promise<boolean> | void) | undefined>;
  // A quote from an older page reads just its origin, not every page in between.
  onReadQuoteSource: Accessor<((message: string) => Promise<void>) | undefined>;
  // Monotonic tick bumped when a live Message lands in the active Conversation.
  groupMessageVersion: Accessor<number | undefined>;
  // Monotonic tick bumped when `neha.group.state_changed` lands for the active Group.
  groupStateVersion?: Accessor<number | undefined>;
  // Registers loaded Thread Messages' Runs into the page's Run->Thread table.
  onNoteThreads: Accessor<((messages: Message[]) => void) | undefined>;
  // Looks up the Thread a Run belongs to from live events and Group snapshots.
  runThreadOf?: (run: string) => string | undefined;
  // Looks up a Run's origin from live queue events and RunView reads, so a
  // background Run's Question never reads as the Chat's own answer wait.
  runOriginOf?: (run: string) => string | undefined;
  // Whether a Run is a Subagent whose Question belongs to the background line.
  isSubagentRun?: (run: string) => boolean;
  computer: Accessor<Computer | null>;
  // Every Computer the page knows, so a row can name one its Bot may use.
  computers: Accessor<Computer[] | undefined>;
  // The desktop shell's paired Computer, null in a browser, and undefined only
  // while that one-shot bridge read is pending.
  localComputerId: Accessor<string | null | undefined>;
  messages: Accessor<Message[]>;
  files: Accessor<Record<string, FileSummary>>;
  // The Chat's approval cards: those still waiting and the ones answered here.
  // The stream shows the waiting ones one at a time, in the order they arrived.
  approvals: Accessor<Approval[]>;
  // Each Approval's request cursor, kept apart from its last event cursor so
  // the stream can place an answered Card where it was asked.
  approvalSeqs: Accessor<Record<string, string> | undefined>;
  // The Chat's credential request cards: those still waiting and the ones
  // answered here.
  credentials: Accessor<VaultRequest[]>;
  // Each credential request's initial request cursor, kept apart from its last
  // event cursor so the stream places the Card where it was asked.
  credentialSeqs: Accessor<Record<string, string> | undefined>;
  // The User's saved Vault entries, so a credential request can offer the
  // entries it may reuse instead of only a new value.
  vaultEntries: Accessor<VaultEntry[] | undefined>;
  questions: Accessor<Record<string, QuestionView>>;
  // Question IDs the Space's attention answer names for this reader, keyed to
  // their Conversation. Absent on a Space that predates attention_list.
  answerableQuestions: Accessor<Readonly<Record<string, string>> | undefined>;
  // Ask the page to read the Space's answerable requests again when a waiting
  // Question has no confirmed answer control yet.
  onRetryQuestions?: () => void;
  groupApprovals: Accessor<GroupApproval[] | undefined>;
  activities: Accessor<RunActivity[] | undefined>;
  // A command is in flight; the composer waits for its answer.
  submitting: Accessor<boolean>;
  // What the Chat is doing, from the merged projection of its Runs. The
  // header, its marks, and the composer all read this one word, so a Run the
  // page does not follow still shows in the Chat.
  status: Accessor<ChatStatus>;
  // Offline or disconnected long enough that live work must not be claimed:
  // spinners pause and Stop hides until a reconnect reconciles the state.
  connectionUncertain?: Accessor<boolean>;
  // How this User's Messages behave while a Bot works when this send names no
  // one-shot choice of its own.
  inFlightMode: Accessor<InFlightMode>;
  // The followed Run waits; the Chat shows the place it holds.
  queue: Accessor<RunProgress | null>;
  // The queued Run's Bot, when a Group Thread shows a queue whose Bot is not
  // the Team's single Bot. The shared queue row names it and opens its work.
  queueBot?: Accessor<{ id: string; name: string } | null>;
  // The Bot's live active work, read by the page; the queue row names its
  // compact capacity from the same snapshot the drawer shows.
  activeWork?: Accessor<BotActiveRunsResult | null>;
  runEvents?: Accessor<number>;
  onOpenActiveWork?: (trigger: HTMLElement, botId?: string) => void;
  // A Run of this Chat is active, whether or not this page follows it. The
  // composer stays live: a Message sent now queues behind the active Runs.
  busy: Accessor<boolean>;
  // The working or waiting target can be stopped.
  canStop: Accessor<boolean>;
  // The followed Run is queued with no running predecessor (busy elsewhere),
  // so the composer's queue row is the single place that names the wait.
  queuedOnly: Accessor<boolean>;
  // The current Conversation's or Thread's active background work.
  background: Accessor<readonly BackgroundWorkItem[] | undefined>;
  // The work row may offer Stop for the current snapshot of work.
  canStopWork: Accessor<boolean>;
  // A work-row Stop is on its way to the Space.
  workStopping: Accessor<boolean>;
  // The last work-row Stop could not finish everything it locked.
  workStopError: Accessor<"failed" | "partial" | null>;
  // Stops the click-time snapshot of work in this Conversation or Thread.
  onStopWork: () => void;
  // Retries only failed targets that still remain stoppable.
  onRetryWorkStop: () => void;
  // The followed Run's stop is on its way to the Space.
  stopping: Accessor<boolean>;
  // Run -> the Computer whose locked desktop refused an action of that Run,
  // for the quiet unlock hint above a single Chat's composer.
  desktopRefusals?: Accessor<Readonly<Record<string, string>> | undefined>;
  // The followed Run's tool activity, while it has any.
  activity: Accessor<RunActivity | null>;
  // The last Run this Chat stopped, if any: one quiet row that shows the end.
  stopped: Accessor<RunActivity | null>;
  // The Thread's latest User-stopped Run, for a Group or Board Thread.
  threadStopped?: (chat: string, thread: string) => RunActivity | null;
  // Retires a Thread stop row when the User sends that Bot another Message.
  retireThreadStoppedForBot?: (chat: string, thread: string, bot: string) => void;
  // The card the User asked to see, an approval or a credential request, so the
  // Chat scrolls to it.
  focus: Accessor<string | null>;
  // The Message a notification named, so the Chat scrolls to it.
  focusMessage: Accessor<string | null>;
  // A one-time request to focus the Composer after opening this Chat.
  composerFocusRequest?: Accessor<{ chat: string; request: number } | null>;
  onComposerFocusHandled?: (request: number) => void;
  // A Library row's origin to locate in this Chat, with the request identity
  // the page and view compare against the Conversation on screen.
  locate: Accessor<ChatLocateRequest | null | undefined>;
  // The request was received (or refused as stale); the page may forget it.
  onLocateHandled?: (request: number) => void;
  onFocused: () => void;
  // Why the followed Run waits for the User's screen: its screen is held, or
  // its Bot asked the User to take control.
  waiting: Accessor<RunWait | null>;
  // The Run the Space names as the Chat's, which is the Run to answer.
  waitingRun: Accessor<string | null>;
  // The User accepted a takeover request: the panel claims the screen when its
  // picture is live.
  claim: Accessor<boolean>;
  // The panel holds the screen, so the page may clear the request.
  onClaimed: () => void;
  // The User answered a takeover request; the page sends it.
  controlRequestPending: Accessor<boolean>;
  onControlRequest: (run: string, takeControl: boolean, localAssistance?: boolean) => void;
  // The approval whose answer is on its way to the Space.
  deciding: Accessor<string | null>;
  // The credential request whose answer is on its way to the Space.
  answering: Accessor<string | null>;
  decidingQuestion: Accessor<string | null>;
  // The draft the composer holds for this Chat. The page keeps one per Chat, so
  // a Chat the User returns to shows the text they left in it.
  draft: Accessor<string>;
  // How many edits the User made to that draft. The page counts them, so a send
  // that sent nothing tells the text it was given from text the User has
  // written since, in this Chat or in a later visit of it.
  edits: Accessor<number>;
  // Writes that draft without counting an edit: the empty text a send leaves,
  // and the text a send that sent nothing puts back.
  onDraft: (text: string) => void;
  // A User's own edit of that draft: what they type, and what a suggestion fills
  // in. The page counts these, so a later send knows the text moved on.
  onEdit: (text: string) => void;
  // A Chat's excerpt is independent of text edits, attachments and Group replies.
  quote: Accessor<ChatQuote | null | undefined>;
  quoteRevision: Accessor<number | undefined>;
  onQuote?: (quote: ChatQuote | null) => void;
  // Per-Thread composer drafts, keyed by Thread id inside the open Group.
  // The page keeps these beside the Group draft; a missing map falls back to
  // the Thread's own visit-local draft.
  threadDrafts: Accessor<Record<string, string> | undefined>;
  threadDraftEdits: Accessor<Record<string, number> | undefined>;
  onThreadDraft?: (thread: string, text: string) => void;
  onThreadEdit?: (thread: string, text: string) => void;
  questionDrafts: Accessor<Record<string, QuestionDraft> | undefined>;
  onQuestionDraft?: (question: string, draft: QuestionDraft) => void;
  // What a send left behind, so the composer knows whether to take its Message
  // back. `unknown` means the client cannot confirm the delivery, so the draft
  // stays where the User left it.
  onSend: (
    text: string,
    files: File[],
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
    options?: SendOptions,
  ) => Promise<SendOutcome>;
  // Unread relevant Threads inside this Group, keyed by Thread root id.
  unreadThreads: Accessor<Record<string, UnreadThreadSummary> | undefined>;
  // Threads of this Group the signed-in User authored or replied to, from the
  // read-state snapshot. Completes the directory's "mine" filter beyond the
  // loaded page.
  participatedThreadIds: Accessor<string[] | undefined>;
  // Persisted read cursors by Conversation (`conv`) or Thread (`conv/thread`).
  readSeqs: Accessor<Record<string, string> | undefined>;
  // Cold-start baseline cursor from the Space.
  readBaselineSeq: Accessor<string | null | undefined>;
  // Snapshot of the Conversation's read cursor at the moment it opened, so the
  // timeline can draw the "New since last visit" divider without jumping after
  // `read_mark` advances the live cursor.
  openReadSeq: Accessor<string | null | undefined>;
  // Tells the runtime which Thread is currently open in this Group so presence
  // and live-message unread folds know what the reader is viewing.
  onActiveThreadChange: Accessor<((threadId: string | null) => void) | undefined>;
  // Tells the runtime whether the Group's main stream is currently visible
  // (`groupView === "stream" && !canvasOpen`), so main-stream roots are not
  // auto-read while the reader views Threads, Board, or Canvas.
  onGroupStreamVisibleChange: Accessor<((visible: boolean) => void) | undefined>;
  // Reports loaded Group Thread summaries so the runtime can seed thread
  // participation without triggering background `read_state_list` refreshes.
  onGroupThreadsLoaded: Accessor<
    ((groupId: string, summaries: readonly ThreadSummary[]) => void) | undefined
  >;
  // Marks one Thread read up to `upToSeq` (or the Space's latest seq).
  onMarkThreadRead: Accessor<
    ((conversationId: string, threadId: string, upToSeq?: string | null) => void) | undefined
  >;
  // Marks every unread Thread in this Group read.
  onMarkAllThreadsRead: Accessor<((groupId: string) => void) | undefined>;
  onDecide: (
    approval: Approval | ApprovalAudienceView,
    allow: boolean,
    lasting: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ) => void;
  onDecideQuestion: (question: QuestionView, decision: QuestionDecision) => void;
  // Saves the value the User typed for one request. A secret leaves with the
  // command and is never kept on this page.
  onSaveCredential: (
    request: VaultRequest,
    submission: CredentialSubmission,
  ) => CredentialActionOutcome;
  // Answers one request with a saved entry, for this Run or from now on.
  onGrantCredential: (
    request: VaultRequest,
    entry: string,
    persistent: boolean,
  ) => CredentialActionOutcome;
  // Declines one credential request, so its Run ends.
  onDeclineCredential: (request: VaultRequest) => CredentialActionOutcome;
  // The reader allows every card that still waits, one answer after another.
  // The page sends the answers, because one answer at a time is its own rule.
  onAllowAll: (approvals: Approval[]) => void;
  // Stops the working target. It answers no approval and sends no Message.
  onStop: () => void;
  // Saves the Model and thinking level of this Chat's Bot in place, from the
  // composer's value. Only the Bot's owner writes it.
  onBotModel?: (model: string | null, thinking: ThinkingLevel | null) => Promise<boolean>;
  // Reads the open Conversation's record again. A Message whose send receipt
  // was lost asks the record through this, so "Check status" is a real read.
  onRefreshConversation?: () => Promise<void>;
  // Retries the failed cold read of this Conversation, waking the socket first.
  onRetryConversation?: () => void;
}

// The Space around the Conversation: the signed-in Account, catalogs,
// deployment flags, workspace health, Provider onboarding, and notifications.
export interface ChatWorkspacePort {
  account: Accessor<Account>;
  // The Space's Users, so the Page viewer may offer the owner the people a
  // Page can be shared with.
  users: Accessor<User[]>;
  models: Accessor<Model[] | undefined>;
  // The Providers those Models belong to, so the composer's Model value can
  // group them and name each group the way Settings does.
  providers: Accessor<Provider[] | undefined>;
  // The catalog vendors, so a Provider groups under the name Readers know.
  vendors: Accessor<CatalogVendor[] | undefined>;
  // True while the built-in catalog is still loading.
  vendorsLoading: Accessor<boolean | undefined>;
  // Direct Console Billing URL on Hosted multi-Space deployments.
  billingUrl: Accessor<string | null | undefined>;
  // Shared workspace quota status read once on boot and refreshed on workspace
  // recheck or Run completion. Undefined falls back to view-local reads.
  quotaStatus: Accessor<QuotaStatusResult | null | undefined>;
  // Re-reads quota status after a Run finishes without refiring workspace lists.
  onRefreshQuotaStatus?: () => Promise<void>;
  // The Space's Groups, so a Bot in one is not offered a Personal Model.
  groups: Accessor<Group[] | undefined>;
  // The Boards the reader can see, so a Page shared through a Board names it.
  boards: Accessor<BoardView[] | undefined>;
  // Whether this is a one-person Local Deployment, so the Group members sheet
  // and the Page viewer drop their multi-human sharing controls.
  soloLocal: Accessor<boolean | undefined>;
  // Whether the Space serves public Pages, so the Page viewer may offer an
  // owner a public read-only link.
  publicPagesEnabled: Accessor<boolean | undefined>;
  // One Bot's shared public template link status, as the shell last read it.
  // Absent on a Local or non-serving Space and for a reader who does not own
  // the Bot; a draft Card then keeps its offline download.
  templateLinkOf?: (bot: string) => BotTemplateStatusResult | undefined;
  // Evaluated feature flags for the signed-in Account.
  featureFlags: Accessor<Record<string, boolean> | undefined>;
  // The command transport the Chat's Page Cards and Page viewer read through.
  commands: Commands;
  // Moves when the record reports a Page change. Every Page Card, and the Page
  // viewer while it is open, reads its Page again when it moves.
  pageEvents: Accessor<number>;
  // Moves when a Task or Board changes.
  taskEvents: Accessor<number | undefined>;
  attentionEntries: Accessor<readonly AttentionEntry[] | undefined>;
  // Soft summons and blocked/failed Task requests the Space's attention answer
  // named for this reader. Absent on older pages and tests that only exercise
  // hard waits.
  attentionSummons?: Accessor<readonly SummonAttentionItem[]>;
  attentionTaskRequests?: Accessor<readonly TaskRequestAttentionItem[]>;
  // Messages whose soft summon was dismissed without replying in this session.
  handledSummons?: Accessor<Readonly<Record<string, true>>>;
  // Marks one Message's soft summon handled after `summon_dismiss` succeeds.
  onSummonDismissed?: (messageId: string) => void;
  // Asks the page to reread the authoritative attention list.
  onRefreshAttention?: () => void;
  // Moves when the record reports an invitation or member change, so an
  // Invitation Card rereads its live status.
  peopleEvents: Accessor<number | undefined>;
  // The live Space policy allowing Personal Providers. Undefined until the
  // shell learns it from a SpaceUpdated event; the view keeps its own policy
  // read as the fallback for that first answer.
  allowPersonalProviders: Accessor<boolean | undefined>;
  // Space settings already read during workspace boot; when provided, avoids a
  // redundant initial `space_settings` command.
  spaceSettings: Accessor<SpaceSettings | null | undefined>;
  // Hosted computer capabilities already read by the enclosing ChatPage; when
  // provided, avoids duplicating `computer_capabilities` across ChatView and
  // ComputerPanel.
  computerCapability: Accessor<ComputerCapability | null | undefined>;
  error: Accessor<string | null>;
  // The shell's last workspace read failed but kept its lists; the error the
  // banner shows can retry that read.
  readFailed: Accessor<boolean | undefined>;
  // The live record subscription reported an error; offers a cache-clearing
  // reload action on the error banner when recovery requires a fresh sync.
  syncError: Accessor<boolean | undefined>;
  onRetryWorkspace?: () => void;
  // Optional reload callback override for tests; defaults to resetAndReloadApp.
  onReloadApp?: () => Promise<boolean>;
  // Re-reads the Space's Models and Providers in place, for the in-chat
  // onboarding card's Check again. It never leaves the open Conversation.
  onRecheckWorkspace?: () => Promise<void>;
  // Re-reads the Computer list after the desktop shell reports this machine's
  // Local Computer connected, so an offline Chat updates without a reload.
  onRefreshComputers?: () => Promise<void> | void;
  // In-chat Provider onboarding actions, used when the Chat's Bot has no
  // usable Model yet.
  providerBusy: Accessor<boolean | undefined>;
  onConnectVendor?: (input: ProviderConnectInput) => Promise<boolean>;
  onConnectProvider?: (input: CustomProviderInput) => Promise<boolean>;
  onPreviewProvider?: ProviderConnectFormProps["onPreviewProvider"];
  onTestProvider?: ProviderConnectFormProps["onTestProvider"];
  notificationBusy?: (scope: NotificationScope) => boolean;
  notificationMuted?: (scope: NotificationScope) => boolean;
  onNotificationMute?: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
}

// The Group (or single Bot) this view shows: its identity, members, threads,
// membership writes, and Group-scoped navigation.
export interface ChatTeamPort {
  bot: Accessor<Bot | null>;
  // Recommended plugin names skipped when this Bot was imported from a template.
  skippedTemplatePlugins: Accessor<readonly string[] | undefined>;
  // The open Chat's carried identity and availability. A revoked Chat has no
  // usable Bot in `bot`, but keeps the name and picture it must render.
  chat: Accessor<Chat | null | undefined>;
  group: Accessor<Group | null | undefined>;
  bots: Accessor<Bot[] | undefined>;
  threadRequest: Accessor<
    | {
        group: string;
        thread: string;
        request: number;
        waitFocus?: { id: string; kind: AttentionEntry["kind"] };
      }
    | null
    | undefined
  >;
  onClearThreadRequest?: () => void;
  // A Group's Members sheet opened from outside the Chat.
  groupMembersRequest: Accessor<GroupMembersRequest | null | undefined>;
  onClearGroupMembersRequest?: () => void;
  onChangeMember?: (
    member: Group["members"][number]["member"],
    add: boolean,
  ) => Promise<string | null>;
  onChangeGrant?: (principal: GroupPrincipal, role: GroupRole | null) => Promise<string | null>;
  onChangeSubscription?: (
    bot: string,
    subscription: "mentions" | "new_threads",
  ) => Promise<string | null>;
  onOpenThreads?: () => void;
  onGroupAction?: (action: GroupAction) => Promise<string | null>;
  // Opens the Group's settings sheet (name and description) from the Group
  // header, so changing them never needs the Roster row menu.
  onGroupSettings?: (group: Group) => void;
  // Restores an archived Group directly from its read-only banner or header menu.
  onRestoreGroup?: () => Promise<string | null>;
  // Opens the New Board form from Group promotion when the User has no active
  // Board yet. The answer names the created Board (`null` on cancel) so the
  // promotion form stays on screen and selects it instead of navigating away.
  onCreateBoard?: (onFinished: (created: string | null) => void) => void;
  // Navigates to a Task promoted from a Group root onto a standalone Board.
  onOpenBoardTask?: (board: string, task: string) => void;
  // Opens one Bot's Memory or Model settings from a sharing notice.
  onOpenBotMemory?: (botId: string) => void;
  onOpenBotModel?: (botId: string) => void;
  // The reader chooses whether to open a new Bot or finish setting it up.
  onCreatedBot?: (bot: Bot, destination: "chat" | "settings") => void;
  // Opens the template review drawer for a `bot_template` Card, either a draft
  // in its Bot's Chat or an import prompt in the Primary Bot's Chat.
  onOpenTemplateCard?: (
    reference: BotTemplateCardReference,
    bot: string,
    status?: BotTemplateCardStatus,
  ) => void;
  // A request to prepare a copy the Chat could not auto-send: a light notice
  // above the composer, not a Message in the stream.
  templateShareHint: Accessor<string | null | undefined>;
  onDismissTemplateShareHint?: () => void;
}

// Navigation and cross-surface actions: opening a Run, plan, Settings page,
// Board Task, or action Card target, and the header's back/Bot links.
export interface ChatActionsPort {
  // Opens an action Card's target. Absent leaves the bar without a handler.
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
  // Opens a 1:1 `task_ref` Card's Thread or Board Task.
  onOpenTaskRef?: (
    reference: TaskRefCardReference,
    waitFocus?: TaskOpenWaitFocus,
  ) => Promise<string | null> | string | null;
  onOpenAllTasks?: () => void;
  // Opens a Group's Board tab from a Task Status Card footer.
  onOpenGroupBoard?: (group: string) => Promise<string | null> | string | null;
  // Opens the app-level Run details reader over this mounted Chat. An action
  // row carries the action the reader should land on.
  onOpenRun?: (run: string, trigger: HTMLElement, focusAction?: string) => void;
  // Opens one action or the Run's usage in the direct inspection sheet.
  onInspect?: (run: string, target: DirectInspectTarget, trigger: HTMLElement) => void;
  // Opens the current single-Chat Run's plan quick look. The page builds the
  // live plan and Stop permission from the Run this row showed.
  onOpenPlan: Accessor<((run: string, trigger: HTMLElement) => void) | undefined>;
  // Opens the Plugins page where an app Card's server signs in. An app that
  // needs a sign-in offers the control only when the Chat was given one.
  onOpenPlugins?: () => void;
  // Opens Settings → Models. A Run that failed on a Model or Provider offers
  // this shortcut beside its reason.
  onOpenModelsSettings?: (model?: string, scope?: ProviderScope) => void;
  // Opens the Bot's own Computer settings, from a queued Hosted Computer hint,
  // so the reader can switch the Bot to a Local Computer. It leaves the Run and
  // its queue entry running.
  onOpenBotComputerSettings?: (botId: string) => void;
  // Opens Settings → Computers at its add-a-Computer flow, from a queued
  // Hosted Computer hint that offers a Local Computer.
  onOpenComputers?: () => void;
  // Opens Settings → Personal Models from an empty Model chooser.
  onOpenPersonalModelsSettings?: () => void;
  // Opens Settings → Approvals from a waiting Approval Card without answering
  // it, so the Run keeps waiting.
  onOpenApprovalsSettings?: () => void;
  // Opens Settings → Channels from the Primary Bot's empty Chat.
  onOpenChannels?: () => void;
  onBack: () => void;
  // Opens the Bot's own page from the Chat's header. The page belongs to the
  // Bot, so its name is the way to it.
  onBot: () => void;
  // The title opens the overview. A collapsed overview keeps a direct gear.
  onBotSettings: Accessor<(() => void) | undefined>;
}

// View chrome: viewport, Screen panel, sidebar, the retiring lifecycle, and
// the Primary Bot's one digest card.
export interface ChatChromePort {
  // The page is at a phone width: the composer speaks to the Bot the way the
  // iOS app does ("Ask {name}") instead of "Message {name}".
  mobile: Accessor<boolean | undefined>;
  // The Primary Bot's one digest card, when one is showing for this Chat,
  // carrying the shared action projection the roster and sheet also read. A
  // Group, a Board, and another Bot's Chat always receive null.
  digest: Accessor<DigestCardView | null | undefined>;
  // Whether the main stream is interactive and uncovered, so the card may
  // report its batch as shown. Covers full/overlay detail and shell overlays.
  digestInteractive?: Accessor<boolean>;
  onDigestToggle?: () => void;
  onDigestDismiss?: () => void;
  onDigestShown?: (fingerprint: string) => void;
  onDigestOpenWaiting?: (target?: AttentionSheetTarget) => void;
  onDigestOpenOutcome?: (outcome: BoardTaskOutcome) => void;
  // Whether the reader has the Bot's screen open beside the Messages.
  screenOpen: Accessor<boolean>;
  // The panel's phase report, so the page can drive the Computer panel.
  onScreenPhaseChange: (state: ScreenState) => void;
  onScreenToggle: () => void;
  sidebarOpen: Accessor<boolean | undefined>;
  // The reader left this Chat: the view is kept mounted, hidden by the page,
  // until every app in it answered the host's teardown request (or the page's
  // bounded wait ends). Its card rows close through the same `closing` path a
  // Message the Chat retired uses, so no frame is removed before it answers.
  retiring: Accessor<boolean | undefined>;
  // The leaving view has no app row left to wait for, so the page may take it —
  // and the frames inside it — away.
  onRetired?: () => void;
  // Reports whether ChatView currently docks a right-hand pane (Thread or Page)
  // so the enclosing page can yield any competing shell sidebar.
  onDockedPaneChange?: (open: boolean) => void;
}

// The view's top-level props: five grouped ports. ChatPage owns the values;
// ChatView provides them to its descendants through the page-private Chat
// context instead of forwarding a flat prop list.
export interface ChatViewProps {
  session: ChatSessionPort;
  workspace: ChatWorkspacePort;
  team: ChatTeamPort;
  actions: ChatActionsPort;
  chrome: ChatChromePort;
}
