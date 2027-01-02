// Test-only helpers that build the Chat view's ports from the flat prop shape
// tests still describe. Every port field is read through an accessor, so a
// flat object with getters (or a signal-backed getter) stays reactive exactly
// like ChatPage's ports. Steiger ignores this file; production code never
// imports it.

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
import type { ConversationLoadState } from "../../model/store";
import type { DigestCardView } from "../../model/surface";
import type { ThreadCache } from "../../model/threadCache";
import type { BackgroundWorkItem } from "../../model/workStop";
import type { GroupAction } from "../GroupActionDialog";

import type {
  ChatActionsPort,
  ChatChromePort,
  ChatSessionPort,
  ChatTeamPort,
  ChatViewProps,
  ChatWorkspacePort,
} from "./props";
export interface ChatFlatProps {
  // The Conversation this mounted view belongs to. The timeline resets its
  // landing and follow state when this identity changes.
  conversationId: string;
  // The runtime-owned snapshots of visited Group Threads and Group workspace
  // lists; omitted by tests that exercise the cold path only.
  threadCache?: ThreadCache;
  // The visual load state of the open Conversation.
  conversationLoadState?: ConversationLoadState;
  // The first authoritative Message and Card read has landed.
  conversationLoaded: boolean;
  // A background read is refreshing the open Conversation behind its content.
  conversationRevalidating?: boolean;
  // Whether the Conversation's auxiliary reads have all settled.
  conversationAuxSettled?: boolean;
  // The last background refresh failed while the cached content stayed shown.
  conversationRefreshFailed?: boolean;
  // A user-initiated background refresh retry is in flight.
  conversationRefreshRetrying?: boolean;
  // Retries the background refresh for the open Conversation.
  onRetryConversationRefresh?: () => Promise<void>;
  // Whether older Messages exist before the oldest loaded Message in this view.
  hasEarlierMessages?: boolean;
  // Messages a deep link prepended ahead of the loaded page; single-Chat
  // document grouping stays broken after them until another Conversation opens.
  detachedMessageIds?: readonly string[];
  // True while an older page of Messages is loading.
  loadingEarlierMessages?: boolean;
  // Fetches and prepends the next older page of Messages.
  onLoadEarlierMessages?: () => Promise<boolean> | void;
  // A quote from an older page reads just its origin, not every page in between.
  onReadQuoteSource?: (message: string) => Promise<void>;
  // Monotonic tick bumped when a live Message lands in the active Conversation.
  groupMessageVersion?: number;
  // Monotonic tick bumped when `neha.group.state_changed` lands for the active Group.
  groupStateVersion?: number;
  // Registers loaded Thread Messages' Runs into the page's Run->Thread table.
  onNoteThreads?: (messages: Message[]) => void;
  // Looks up the Thread a Run belongs to from live events and Group snapshots.
  runThreadOf?: (run: string) => string | undefined;
  // Looks up a Run's origin from live events and RunView reads.
  runOriginOf?: (run: string) => string | undefined;
  // Whether a Run is a Subagent.
  isSubagentRun?: (run: string) => boolean;
  account: Account;
  // The Space's Users, so the Page viewer may offer the owner the people a
  // Page can be shared with.
  users: User[];
  models?: Model[];
  // The Providers those Models belong to, so the composer's Model value can
  // group them and name each group the way Settings does.
  providers?: Provider[];
  // The catalog vendors, so a Provider groups under the name Readers know.
  vendors?: CatalogVendor[];
  // True while the built-in catalog is still loading.
  vendorsLoading?: boolean;
  // Direct Console Billing URL on Hosted multi-Space deployments.
  billingUrl?: string | null;
  // Shared workspace quota status read once on boot and refreshed on workspace
  // recheck or Run completion. Undefined falls back to view-local reads.
  quotaStatus?: QuotaStatusResult | null;
  // Re-reads quota status after a Run finishes without refiring workspace lists.
  onRefreshQuotaStatus?: () => Promise<void>;
  // The Space's Groups, so a Bot in one is not offered a Personal Model.
  groups?: Group[];
  // The Boards the reader can see, so a Page shared through a Board names it.
  boards?: BoardView[];
  // Whether this is a one-person Local Deployment, so the Group members sheet
  // and the Page viewer drop their multi-human sharing controls.
  soloLocal?: boolean;
  // Whether the Space serves public Pages, so the Page viewer may offer an
  // owner a public read-only link.
  publicPagesEnabled?: boolean;
  // One Bot's shared public template link status, as the shell last read it.
  // Absent on a Local or non-serving Space and for a reader who does not own
  // the Bot; a draft Card then keeps its offline download.
  templateLinkOf?: (bot: string) => BotTemplateStatusResult | undefined;
  // Evaluated feature flags for the signed-in Account.
  featureFlags?: Record<string, boolean>;
  // The command transport the Chat's Page Cards and Page viewer read through.
  commands: Commands;
  // Moves when the record reports a Page change. Every Page Card, and the Page
  // viewer while it is open, reads its Page again when it moves.
  pageEvents: number;
  // Moves when a Task or Board changes.
  taskEvents?: number;
  threadRequest?: {
    group: string;
    thread: string;
    request: number;
    waitFocus?: { id: string; kind: AttentionEntry["kind"] };
  } | null;
  onClearThreadRequest?: () => void;
  attentionEntries?: readonly AttentionEntry[];
  attentionSummons?: readonly SummonAttentionItem[];
  attentionTaskRequests?: readonly TaskRequestAttentionItem[];
  handledSummons?: Record<string, true>;
  onSummonDismissed?: (message: string) => void;
  onRefreshAttention?: () => void;
  bot: Bot | null;
  // Recommended plugin names skipped when this Bot was imported from a template.
  skippedTemplatePlugins?: readonly string[];
  // The open Chat's carried identity and availability. A revoked Chat has no
  // usable Bot in `bot`, but keeps the name and picture it must render.
  chat?: Chat | null;
  group?: Group | null;
  bots?: Bot[];
  groupApprovals?: GroupApproval[];
  activities?: RunActivity[];
  computer: Computer | null;
  // Every Computer the page knows, so a row can name one its Bot may use.
  computers?: Computer[];
  // The desktop shell's paired Computer, null in a browser, and undefined only
  // while that one-shot bridge read is pending.
  localComputerId?: string | null;
  messages: Message[];
  files: Record<string, FileSummary>;
  // The Chat's approval cards: those still waiting and the ones answered here.
  // The stream shows the waiting ones one at a time, in the order they arrived.
  approvals: Approval[];
  // Each Approval's request cursor, kept apart from its last event cursor so
  // the stream can place an answered Card where it was asked.
  approvalSeqs?: Record<string, string>;
  // The Chat's credential request cards: those still waiting and the ones
  // answered here.
  credentials: VaultRequest[];
  // Each credential request's initial request cursor, kept apart from its last
  // event cursor so the stream places the Card where it was asked.
  credentialSeqs?: Record<string, string>;
  // The User's saved Vault entries, so a credential request can offer the
  // entries it may reuse instead of only a new value.
  vaultEntries?: VaultEntry[];
  questions: Record<string, QuestionView>;
  // Question IDs the Space's attention answer names for this reader, keyed to
  // their Conversation. Absent on a Space that predates attention_list.
  answerableQuestions?: Readonly<Record<string, string>>;
  // Ask the page to read the Space's answerable requests again when a waiting
  // Question has no confirmed answer control yet.
  onRetryQuestions?: () => void;
  // A command is in flight; the composer waits for its answer.
  submitting: boolean;
  // What the Chat is doing, from the merged projection of its Runs. The
  // header, its marks, and the composer all read this one word, so a Run the
  // page does not follow still shows in the Chat.
  status: ChatStatus;
  // How this User's Messages behave while a Bot works when this send names no
  // one-shot choice of its own.
  inFlightMode: InFlightMode;
  // The followed Run waits; the Chat shows the place it holds.
  queue: RunProgress | null;
  // The queued Run's Bot, when a Group Thread shows a queue for one Bot.
  queueBot?: { id: string; name: string } | null;
  // The Bot's live active work, read by the page.
  activeWork?: BotActiveRunsResult | null;
  runEvents?: number;
  onOpenActiveWork?: (trigger: HTMLElement, botId?: string) => void;
  // The followed Run is queued with no running predecessor (busy elsewhere).
  queuedOnly?: boolean;
  // A Run of this Chat is active, whether or not this page follows it. The
  // composer stays live: a Message sent now queues behind the active Runs.
  busy: boolean;
  // The working or waiting target can be stopped.
  canStop: boolean;
  // The current Conversation's or Thread's active background work.
  background?: readonly BackgroundWorkItem[];
  // Offline or disconnected long enough that live work must not be claimed.
  connectionUncertain?: boolean;
  // The work row may offer Stop for the current snapshot of work.
  canStopWork?: boolean;
  // A work-row Stop is on its way to the Space.
  workStopping?: boolean;
  // The last work-row Stop could not finish everything it locked.
  workStopError?: "failed" | "partial" | null;
  onStopWork?: () => void;
  onRetryWorkStop?: () => void;
  // The followed Run's stop is on its way to the Space.
  stopping: boolean;
  // Moves when the record reports an invitation or member change, so an
  // Invitation Card rereads its live status.
  peopleEvents?: number;
  // The live Space policy allowing Personal Providers. Undefined until the
  // shell learns it from a SpaceUpdated event; the view keeps its own policy
  // read as the fallback for that first answer.
  allowPersonalProviders?: boolean;
  // Space settings already read during workspace boot; when provided, avoids a
  // redundant initial `space_settings` command.
  spaceSettings?: SpaceSettings | null;
  // Hosted computer capabilities already read by the enclosing ChatPage; when
  // provided, avoids duplicating `computer_capabilities` across ChatView and
  // ComputerPanel.
  computerCapability?: ComputerCapability | null;
  // Opens an action Card's target. Absent leaves the bar without a handler.
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
  // Opens a 1:1 `task_ref` Card's Thread or Board Task.
  onOpenTaskRef?: (
    reference: TaskRefCardReference,
    waitFocus?: TaskOpenWaitFocus,
  ) => Promise<string | null> | string | null;
  onOpenAllTasks?: () => void;
  onOpenGroupBoard?: (group: string) => Promise<string | null> | string | null;
  // Restores an archived Group directly from its read-only banner or header menu.
  onRestoreGroup?: () => Promise<string | null>;
  // A Group's Members sheet opened from outside the Chat.
  groupMembersRequest?: GroupMembersRequest | null;
  onClearGroupMembersRequest?: () => void;
  // Stops the working target. It answers no approval and sends no Message.
  onStop: () => void;
  // Saves the Model and thinking level of this Chat's Bot in place, from the
  // composer's value. Only the Bot's owner writes it.
  onBotModel?: (model: string | null, thinking: ThinkingLevel | null) => Promise<boolean>;
  onRetryConversation?: () => void;
  // The followed Run's tool activity, while it has any.
  activity: RunActivity | null;
  // The last Run this Chat stopped, if any: one quiet row that shows the end.
  stopped: RunActivity | null;
  // The Thread's latest User-stopped Run, for a Group or Board Thread.
  threadStopped?: ChatSessionPort["threadStopped"];
  // Retires a Thread stop row when the User sends that Bot another Message.
  retireThreadStoppedForBot?: ChatSessionPort["retireThreadStoppedForBot"];
  // The card the User asked to see, an approval or a credential request, so the
  // Chat scrolls to it.
  focus: string | null;
  // The page is at a phone width: the composer speaks to the Bot the way the
  // iOS app does ("Ask {name}") instead of "Message {name}".
  mobile?: boolean;
  // The Message a notification named, so the Chat scrolls to it.
  focusMessage: string | null;
  // A Library row's origin to locate in this Chat, with the request identity
  // the page and view compare against the Conversation on screen.
  locate?: ChatLocateRequest | null;
  // The request was received (or refused as stale); the page may forget it.
  onLocateHandled?: (request: number) => void;
  onFocused: () => void;
  // The Primary Bot's one digest card, when one is showing for this Chat,
  // carrying the shared action projection the roster and sheet also read. A
  // Group, a Board, and another Bot's Chat always receive null.
  digest?: DigestCardView | null;
  digestInteractive?: boolean;
  onDigestToggle?: () => void;
  onDigestDismiss?: () => void;
  onDigestShown?: (fingerprint: string) => void;
  onDigestOpenWaiting?: (target?: AttentionSheetTarget) => void;
  onDigestOpenOutcome?: (outcome: BoardTaskOutcome) => void;
  // Whether the reader has the Bot's screen open beside the Messages.
  screenOpen: boolean;
  onScreenToggle: () => void;
  // The title opens the overview. A collapsed overview keeps a direct gear.
  onBotSettings?: () => void;
  sidebarOpen?: boolean;
  // Why the followed Run waits for the User's screen: its screen is held, or
  // its Bot asked the User to take control.
  waiting: RunWait | null;
  // The Run the Space names as the Chat's, which is the Run to answer.
  waitingRun: string | null;
  // The User accepted a takeover request: the panel claims the screen when its
  // picture is live.
  claim: boolean;
  // The panel holds the screen, so the page may clear the request.
  onClaimed: () => void;
  // The User answered a takeover request; the page sends it.
  controlRequestPending: boolean;
  onControlRequest: (run: string, takeControl: boolean) => void;
  // The approval whose answer is on its way to the Space.
  deciding: string | null;
  // The credential request whose answer is on its way to the Space.
  answering: string | null;
  decidingQuestion: string | null;
  error: string | null;
  // The shell's last workspace read failed but kept its lists; the error the
  // banner shows can retry that read.
  readFailed?: boolean;
  // The live record subscription reported an error; offers a cache-clearing
  // reload action on the error banner when recovery requires a fresh sync.
  syncError?: boolean;
  onRetryWorkspace?: () => void;
  // Optional reload callback override for tests; defaults to resetAndReloadApp.
  onReloadApp?: () => Promise<boolean>;
  // Re-reads the Space's Models and Providers in place, for the in-chat
  // onboarding card's Check again. It never leaves the open Conversation.
  onRecheckWorkspace?: () => Promise<void>;
  // Reads the open Conversation's record again. A Message whose send receipt
  // was lost asks the record through this, so "Check status" is a real read.
  onRefreshConversation?: () => Promise<void>;
  // Re-reads the Computer list after the desktop shell reports this machine's
  // Local Computer connected, so an offline Chat updates without a reload.
  onRefreshComputers?: () => Promise<void> | void;
  // Reports whether ChatView currently docks a right-hand pane (Thread or Page)
  // so the enclosing page can yield any competing shell sidebar.
  onDockedPaneChange?: (open: boolean) => void;
  // The draft the composer holds for this Chat. The page keeps one per Chat, so
  // a Chat the User returns to shows the text they left in it.
  draft: string;
  // How many edits the User made to that draft. The page counts them, so a send
  // that sent nothing tells the text it was given from text the User has
  // written since, in this Chat or in a later visit of it.
  edits: number;
  // Writes that draft without counting an edit: the empty text a send leaves,
  // and the text a send that sent nothing puts back.
  onDraft: (text: string) => void;
  // A User's own edit of that draft: what they type, and what a suggestion fills
  // in. The page counts these, so a later send knows the text moved on.
  onEdit: (text: string) => void;
  // A Chat's excerpt is independent of text edits, attachments and Group replies.
  quote?: ChatQuote | null;
  quoteRevision?: number;
  onQuote?: (quote: ChatQuote | null) => void;
  // Per-Thread composer drafts, keyed by Thread id inside the open Group.
  // The page keeps these beside the Group draft; a missing map falls back to
  // the Thread's own visit-local draft.
  threadDrafts?: Record<string, string>;
  threadDraftEdits?: Record<string, number>;
  onThreadDraft?: (thread: string, text: string) => void;
  onThreadEdit?: (thread: string, text: string) => void;
  questionDrafts?: Record<string, QuestionDraft>;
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
  // Opens one Bot's Memory or Model settings from a sharing notice.
  onOpenBotMemory?: (botId: string) => void;
  onOpenBotModel?: (botId: string) => void;
  // Opens the New Board form from Group promotion when the User has no active
  // Board yet. The answer names the created Board (`null` on cancel) so the
  // promotion form stays on screen and selects it instead of navigating away.
  onCreateBoard?: (onFinished: (created: string | null) => void) => void;
  // Navigates to a Task promoted from a Group root onto a standalone Board.
  onOpenBoardTask?: (board: string, task: string) => void;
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
  templateShareHint?: string | null;
  onDismissTemplateShareHint?: () => void;
  // Opens the app-level Run details reader over this mounted Chat. An action
  // row carries the action the reader should land on.
  onOpenRun?: (run: string, trigger: HTMLElement, focusAction?: string) => void;
  // Opens the current single-Chat Run's plan quick look. The page builds the
  // live plan and Stop permission from the Run this row showed.
  onOpenPlan?: (run: string, trigger: HTMLElement) => void;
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
  // In-chat Provider onboarding actions, used when the Chat's Bot has no
  // usable Model yet.
  providerBusy?: boolean;
  onConnectVendor?: (input: ProviderConnectInput) => Promise<boolean>;
  onConnectProvider?: (input: CustomProviderInput) => Promise<boolean>;
  onPreviewProvider?: ProviderConnectFormProps["onPreviewProvider"];
  onTestProvider?: ProviderConnectFormProps["onTestProvider"];
  onGroupAction?: (action: GroupAction) => Promise<string | null>;
  // Opens the Group's settings sheet (name and description) from the Group
  // header, so changing them never needs the Roster row menu.
  onGroupSettings?: (group: Group) => void;
  notificationBusy?: (scope: NotificationScope) => boolean;
  notificationMuted?: (scope: NotificationScope) => boolean;
  onNotificationMute?: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  // Unread relevant Threads inside this Group, keyed by Thread root id.
  unreadThreads?: Record<string, UnreadThreadSummary>;
  // Threads of this Group the signed-in User authored or replied to.
  participatedThreadIds?: string[];
  // Persisted read cursors by Conversation (`conv`) or Thread (`conv/thread`).
  readSeqs?: Record<string, string>;
  // Cold-start baseline cursor from the Space.
  readBaselineSeq?: string | null;
  // Snapshot of the Conversation's read cursor at the moment it opened, so the
  // timeline can draw the "New since last visit" divider without jumping after
  // `read_mark` advances the live cursor.
  openReadSeq?: string | null;
  // Tells the runtime which Thread is currently open in this Group so presence
  // and live-message unread folds know what the reader is viewing.
  onActiveThreadChange?: (threadId: string | null) => void;
  // Tells the runtime whether the Group's main stream is currently visible
  // (`groupView === "stream" && !canvasOpen`), so main-stream roots are not
  // auto-read while the reader views Threads, Board, or Canvas.
  onGroupStreamVisibleChange?: (visible: boolean) => void;
  // Reports loaded Group Thread summaries so the runtime can seed thread
  // participation without triggering background `read_state_list` refreshes.
  onGroupThreadsLoaded?: (groupId: string, summaries: readonly ThreadSummary[]) => void;
  // Marks one Thread read up to `upToSeq` (or the Space's latest seq).
  onMarkThreadRead?: (conversationId: string, threadId: string, upToSeq?: string | null) => void;
  // Marks every unread Thread in this Group read.
  onMarkAllThreadsRead?: (groupId: string) => void;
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
  onBack: () => void;
  // Opens the Bot's own page from the Chat's header. The page belongs to the
  // Bot, so its name is the way to it.
  onBot: () => void;
  // The reader left this Chat: the view is kept mounted, hidden by the page,
  // until every app in it answered the host's teardown request (or the page's
  // bounded wait ends). Its card rows close through the same `closing` path a
  // Message the Chat retired uses, so no frame is removed before it answers.
  retiring?: boolean;
  // The leaving view has no app row left to wait for, so the page may take it —
  // and the frames inside it — away.
  onRetired?: () => void;
}

export function chatPortsFromFlat(flat: Record<string, unknown>): ChatViewProps {
  const read =
    <T>(name: string): Accessor<T> =>
    () =>
      flat[name] as T;
  const fn = <T>(name: string): T => flat[name] as T;
  return {
    session: {
      conversationId: read("conversationId"),
      threadCache: flat.threadCache as ThreadCache | undefined,
      conversationLoadState: () => {
        const explicit = flat.conversationLoadState;
        if (explicit !== undefined) {
          return typeof explicit === "function"
            ? (explicit as () => ConversationLoadState)()
            : (explicit as ConversationLoadState);
        }
        return flat.conversationLoaded ? "ready" : "loading";
      },
      conversationLoaded: read("conversationLoaded"),
      conversationRevalidating: () =>
        (flat.conversationRevalidating as boolean | undefined) ?? false,
      conversationAuxSettled:
        flat.conversationAuxSettled === undefined
          ? undefined
          : () => flat.conversationAuxSettled as boolean,
      conversationRefreshFailed: () =>
        (flat.conversationRefreshFailed as boolean | undefined) ?? false,
      conversationRefreshRetrying:
        flat.conversationRefreshRetrying === undefined
          ? undefined
          : () => flat.conversationRefreshRetrying as boolean,
      onRetryConversationRefresh: fn("onRetryConversationRefresh"),
      hasEarlierMessages: read("hasEarlierMessages"),
      detachedMessageIds: read("detachedMessageIds"),
      loadingEarlierMessages: read("loadingEarlierMessages"),
      onLoadEarlierMessages: read("onLoadEarlierMessages"),
      onReadQuoteSource: read("onReadQuoteSource"),
      groupMessageVersion: read("groupMessageVersion"),
      groupStateVersion: read("groupStateVersion"),
      onNoteThreads: read("onNoteThreads"),
      runThreadOf: fn("runThreadOf"),
      runOriginOf: fn("runOriginOf"),
      isSubagentRun: fn("isSubagentRun"),
      computer: read("computer"),
      computers: read("computers"),
      localComputerId: read("localComputerId"),
      messages: read("messages"),
      files: read("files"),
      approvals: read("approvals"),
      approvalSeqs: read("approvalSeqs"),
      credentials: read("credentials"),
      credentialSeqs: read("credentialSeqs"),
      vaultEntries: read("vaultEntries"),
      questions: read("questions"),
      answerableQuestions: read("answerableQuestions"),
      onRetryQuestions: fn("onRetryQuestions"),
      groupApprovals: read("groupApprovals"),
      activities: read("activities"),
      submitting: read("submitting"),
      status: read("status"),
      inFlightMode: read("inFlightMode"),
      queue: read("queue"),
      queueBot: read("queueBot"),
      activeWork: read("activeWork"),
      runEvents: () => (flat.runEvents as number | undefined) ?? 0,
      onOpenActiveWork: fn("onOpenActiveWork"),
      queuedOnly: read("queuedOnly"),
      busy: read("busy"),
      canStop: read("canStop"),
      background: read("background"),
      connectionUncertain: () => flat.connectionUncertain === true,
      canStopWork: read("canStopWork"),
      workStopping: read("workStopping"),
      workStopError: read("workStopError"),
      onStopWork: () => (flat.onStopWork as (() => void) | undefined)?.(),
      onRetryWorkStop: () => (flat.onRetryWorkStop as (() => void) | undefined)?.(),
      stopping: read("stopping"),
      activity: read("activity"),
      stopped: read("stopped"),
      threadStopped: flat.threadStopped as ChatSessionPort["threadStopped"],
      retireThreadStoppedForBot:
        flat.retireThreadStoppedForBot as ChatSessionPort["retireThreadStoppedForBot"],
      focus: read("focus"),
      focusMessage: read("focusMessage"),
      locate: read("locate"),
      onLocateHandled: fn("onLocateHandled"),
      onFocused: fn("onFocused"),
      waiting: read("waiting"),
      waitingRun: read("waitingRun"),
      claim: read("claim"),
      onClaimed: fn("onClaimed"),
      controlRequestPending: read("controlRequestPending"),
      onControlRequest: fn("onControlRequest"),
      deciding: read("deciding"),
      answering: read("answering"),
      decidingQuestion: read("decidingQuestion"),
      draft: read("draft"),
      edits: read("edits"),
      onDraft: fn("onDraft"),
      onEdit: fn("onEdit"),
      quote: read("quote"),
      quoteRevision: read("quoteRevision"),
      onQuote: fn("onQuote"),
      threadDrafts: read("threadDrafts"),
      threadDraftEdits: read("threadDraftEdits"),
      onThreadDraft: fn("onThreadDraft"),
      onThreadEdit: fn("onThreadEdit"),
      questionDrafts: read("questionDrafts"),
      onQuestionDraft: fn("onQuestionDraft"),
      unreadThreads: read("unreadThreads"),
      participatedThreadIds: read("participatedThreadIds"),
      readSeqs: read("readSeqs"),
      readBaselineSeq: read("readBaselineSeq"),
      openReadSeq: read("openReadSeq"),
      onActiveThreadChange: read("onActiveThreadChange"),
      onGroupStreamVisibleChange: read("onGroupStreamVisibleChange"),
      onGroupThreadsLoaded: read("onGroupThreadsLoaded"),
      onMarkThreadRead: read("onMarkThreadRead"),
      onMarkAllThreadsRead: read("onMarkAllThreadsRead"),
      onDecideQuestion: fn("onDecideQuestion"),
      onSaveCredential: fn("onSaveCredential"),
      onGrantCredential: fn("onGrantCredential"),
      onDeclineCredential: fn("onDeclineCredential"),
      onAllowAll: fn("onAllowAll"),
      onStop: fn("onStop"),
      onBotModel: fn("onBotModel"),
      onRetryConversation: fn("onRetryConversation"),
      onRefreshConversation: fn("onRefreshConversation"),
      onSend: fn("onSend"),
      onDecide: fn("onDecide"),
    },
    workspace: {
      account: read("account"),
      users: read("users"),
      models: read("models"),
      providers: read("providers"),
      vendors: read("vendors"),
      vendorsLoading: read("vendorsLoading"),
      billingUrl: read("billingUrl"),
      quotaStatus: read("quotaStatus"),
      onRefreshQuotaStatus: fn("onRefreshQuotaStatus"),
      groups: read("groups"),
      boards: read("boards"),
      soloLocal: read("soloLocal"),
      publicPagesEnabled: read("publicPagesEnabled"),
      templateLinkOf: fn("templateLinkOf"),
      featureFlags: read("featureFlags"),
      commands: fn("commands"),
      pageEvents: read("pageEvents"),
      taskEvents: read("taskEvents"),
      attentionEntries: read("attentionEntries"),
      attentionSummons: read("attentionSummons"),
      attentionTaskRequests: read("attentionTaskRequests"),
      handledSummons: read("handledSummons"),
      onSummonDismissed: fn("onSummonDismissed"),
      onRefreshAttention: fn("onRefreshAttention"),
      peopleEvents: read("peopleEvents"),
      allowPersonalProviders: read("allowPersonalProviders"),
      spaceSettings: read("spaceSettings"),
      computerCapability: read("computerCapability"),
      error: read("error"),
      readFailed: read("readFailed"),
      syncError: read("syncError"),
      onRetryWorkspace: fn("onRetryWorkspace"),
      onReloadApp: fn("onReloadApp"),
      onRecheckWorkspace: fn("onRecheckWorkspace"),
      onRefreshComputers: fn("onRefreshComputers"),
      providerBusy: read("providerBusy"),
      onConnectVendor: fn("onConnectVendor"),
      onConnectProvider: fn("onConnectProvider"),
      onPreviewProvider: fn("onPreviewProvider"),
      onTestProvider: fn("onTestProvider"),
      notificationBusy: fn("notificationBusy"),
      notificationMuted: fn("notificationMuted"),
      onNotificationMute: fn("onNotificationMute"),
    },
    team: {
      bot: read("bot"),
      skippedTemplatePlugins: read("skippedTemplatePlugins"),
      chat: read("chat"),
      group: read("group"),
      bots: read("bots"),
      threadRequest: read("threadRequest"),
      onClearThreadRequest: fn("onClearThreadRequest"),
      groupMembersRequest: read("groupMembersRequest"),
      onClearGroupMembersRequest: fn("onClearGroupMembersRequest"),
      onChangeGrant: fn("onChangeGrant"),
      onOpenThreads: fn("onOpenThreads"),
      onGroupAction: fn("onGroupAction"),
      onGroupSettings: fn("onGroupSettings"),
      onRestoreGroup: fn("onRestoreGroup"),
      onCreateBoard: fn("onCreateBoard"),
      onOpenBoardTask: fn("onOpenBoardTask"),
      onOpenBotMemory: fn("onOpenBotMemory"),
      onOpenBotModel: fn("onOpenBotModel"),
      onCreatedBot: fn("onCreatedBot"),
      templateShareHint: read("templateShareHint"),
      onDismissTemplateShareHint: fn("onDismissTemplateShareHint"),
      onChangeMember: fn("onChangeMember"),
      onChangeSubscription: fn("onChangeSubscription"),
      onOpenTemplateCard: fn("onOpenTemplateCard"),
    },
    actions: {
      onOpenAction: fn("onOpenAction"),
      onOpenTaskRef: fn("onOpenTaskRef"),
      onOpenAllTasks: fn("onOpenAllTasks"),
      onOpenGroupBoard: fn("onOpenGroupBoard"),
      onOpenRun: fn("onOpenRun"),
      onOpenPlan: read("onOpenPlan"),
      onOpenPlugins: fn("onOpenPlugins"),
      onOpenModelsSettings: fn("onOpenModelsSettings"),
      onOpenBotComputerSettings: fn("onOpenBotComputerSettings"),
      onOpenComputers: fn("onOpenComputers"),
      onOpenPersonalModelsSettings: fn("onOpenPersonalModelsSettings"),
      onOpenApprovalsSettings: fn("onOpenApprovalsSettings"),
      onOpenChannels: fn("onOpenChannels"),
      onBack: fn("onBack"),
      onBot: fn("onBot"),
      onBotSettings: read("onBotSettings"),
    },
    chrome: {
      mobile: read("mobile"),
      digest: read("digest"),
      digestInteractive: read("digestInteractive"),
      onDigestToggle: fn("onDigestToggle"),
      onDigestDismiss: fn("onDigestDismiss"),
      onDigestShown: fn("onDigestShown"),
      onDigestOpenWaiting: fn("onDigestOpenWaiting"),
      onDigestOpenOutcome: fn("onDigestOpenOutcome"),
      screenOpen: read("screenOpen"),
      onScreenPhaseChange: fn("onScreenPhaseChange"),
      onScreenToggle: fn("onScreenToggle"),
      sidebarOpen: read("sidebarOpen"),
      retiring: read("retiring"),
      onRetired: fn("onRetired"),
      onDockedPaneChange: fn("onDockedPaneChange"),
    },
  };
}

// The stream's own view fields, read from a flat test fixture through getters
// so signal-backed values stay live.
const TIMELINE_VIEW_FIELDS = [
  "activities",
  "emptyOnboarding",
  "hideEmpty",
  "thread",
  "modelReadiness",
  "voiceActive",
  "composerStop",
  "messageInteraction",
  "holdHintBlocked",
  "modelsLoaded",
  "justConnected",
  "fold",
  "playback",
  "billingSupportUrl",
  "deploymentCredit",
  "connectionAvailable",
  "hasDeploymentModels",
  "deploymentModelBlocked",
  "quotaBannerShown",
  "privateOwnBot",
  "allowPersonalProviders",
  "personalModelDisabled",
  "canSwitchModel",
  "hideReply",
  "threadSummaries",
  "tasks",
  "titles",
  "activeThread",
  "waitingThreadIds",
  "unreadAfterSeq",
  "canTrackFromChat",
  "codingAction",
  "codingThread",
  "waitingByThread",
  "emptyAvatarCue",
] as const;

// group_threads_list returns each root, even before its first reply.
export function rootSummaries(messages: Message[], ...replied: string[]): ThreadSummary[] {
  return messages.map(({ id, chat, author, text, at: created, seq }) => {
    const latest = replied.includes(id)
      ? {
          author,
          preview: "Latest reply",
          at: new Date(2026, 0, 1, 9, 15).toISOString(),
          seq: `reply-${id}`,
        }
      : null;
    return {
      thread: {
        id,
        chat,
        author,
        preview: text,
        created,
        created_seq: seq,
        reply_count: latest ? 1 : 0,
        latest,
        participants: [author],
        last_activity: latest?.at ?? created,
        last_activity_seq: latest?.seq ?? seq,
      },
      status: "idle",
    };
  });
}

export function messageTimelineViewFromFlat(
  flat: Record<string, unknown>,
): import("./MessageTimeline").MessageTimelineView {
  const view: Record<string, unknown> = {};
  for (const name of TIMELINE_VIEW_FIELDS) {
    Object.defineProperty(view, name, { enumerable: true, get: () => flat[name] });
  }
  return view as unknown as import("./MessageTimeline").MessageTimelineView;
}

export function messageTimelineActionsFromFlat(
  flat: Record<string, unknown>,
): import("./MessageTimeline").MessageTimelineActions {
  return {
    onSend: flat.onSend as never,
    onOpenPage: (flat.onOpenPage as never) ?? (() => {}),
    onSuggest: flat.onSuggest as never,
    onPrompt: flat.onPrompt as never,
    onQuoteSelection: flat.onQuoteSelection as never,
    onReply: (flat.onReply as never) ?? (() => {}),
    onOpenThread: flat.onOpenThread as never,
    onPromoteTask: flat.onPromoteTask as never,
    onEditTask: flat.onEditTask as never,
    onTaskChanged: flat.onTaskChanged as never,
  };
}
