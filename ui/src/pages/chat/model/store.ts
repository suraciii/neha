// The chat page's state: the Chats and their active surface, the Run it
// follows, the cards that wait for an answer, and the Bot details panel.

import type { StoreSetter } from "solid-js";
import type {
  Approval,
  AttentionItem,
  BoardTaskOutcome,
  Bot,
  Chat,
  ChatStatus,
  Computer,
  ComputerUpdateNotice,
  FileSummary,
  Group,
  GroupApproval,
  InstalledPlugin,
  McpServer,
  MemoryList,
  Message,
  OutgoingDraftValues,
  Preview,
  QuestionView,
  RelevantPreview,
  Rule,
  RunProgress,
  RunWait,
  Skill,
  SummonAttentionItem,
  TaskRequestAttentionItem,
  UnreadThreadSummary,
  User,
  VaultRequest,
} from "@/shared/api";
import { indexFiles } from "@/shared/api";
import { byApproval, isAudienceApproval } from "@/shared/lib/chat";
import type { AttentionLocalHandled } from "@/shared/lib/domain";
import { compareSeq, sameJson } from "@/shared/lib/primitives";
import type { QuestionDraft } from "@/widgets/answer-cards";
import { type AutomationState, emptyAutomations } from "./automation";
import type { ChatQuote } from "./chatQuote";
import { byRequest, isRequestAnswered, mergeCredentials } from "./credentials";
import { emptyMemories } from "./panels";
import type { ChatRuns, RunStep } from "./runs";

// The chat slice's store setter, so the helpers below write the page's own state
// without reaching into the shell.
export type ChatSetter = StoreSetter<ChatState>;

// The Space's live policies. Null until a SpaceUpdated event or a policy read
// names the value; a policy write patches only the fields it changed, so an
// event that omits `allow_personal_providers` keeps the value already held.
export interface SpacePolicyState {
  allowPersonalProviders: boolean | null;
  automationsPaused: boolean | null;
}

export function emptySpacePolicy(): SpacePolicyState {
  return { allowPersonalProviders: null, automationsPaused: null };
}

// The identities the Space's attention_list last named for this session, by
// kind: each id maps to the Conversation that holds it. Ordinary reads and
// navigation never write this table; only an authoritative calibration
// replaces it, and a request event adds the identity the Space just sent.
export interface AttentionIdentities {
  questions: Record<string, string>;
  approvals: Record<string, string>;
  requests: Record<string, string>;
  takeovers: Record<string, string>;
}

export function emptyAttentionIdentities(): AttentionIdentities {
  return { questions: {}, approvals: {}, requests: {}, takeovers: {} };
}

// What opened the one digest card: a return after being away, or the User
// asking the Primary Bot about progress.
export type DigestTrigger = "away" | "asked";

// The Primary Bot's one digest card. New items refresh this same state in
// place; they never add a second card or a Chat Message.
export interface DigestCardState {
  // The backlog fingerprint the summary describes.
  fingerprint: string;
  // The two or three sentence summary the card shows.
  summary: string;
  // Whether the shared Model wrote the summary or the Space's fallback did.
  source: "model" | "fallback";
  // How many unmuted requests wait for the User when the card opened.
  waiting: number;
  // How many recent Board Task results were unread when it was taken.
  unreadOutcomes: number;
  // The snapshot's reported backlog; the card's live threshold uses the local
  // unmuted waiting count plus recent outcomes.
  backlog: number;
  // Whether the User folded the card to its header.
  collapsed: boolean;
  // What opened the card.
  trigger: DigestTrigger;
  // Local Computers whose Neha needs an update, or has one available, when
  // the snapshot was taken.
  computerUpdates: ComputerUpdateNotice[];
  // The verifiable members (waiting request keys and outcome task:seq
  // identities) this batch described when it opened or refreshed. Below the
  // threshold only a remaining member of this same batch may keep the card;
  // once every recorded member is gone the batch is revoked. Absent when the
  // card was opened without a verifiable local projection.
  members?: string[];
}

// The single visual loading state of the open Conversation. `failed` is a
// cold read that did not land: the stream must show its retry, never an empty
// Chat or the new-conversation welcome.
export type ConversationLoadState = "idle" | "loading" | "ready" | "failed";

export interface ConversationLoadPatch {
  conversationLoadState: ConversationLoadState;
  conversationLoaded: boolean;
  conversationRevalidating: boolean;
}

// A deep link may trust the loaded Messages only once the background
// revalidation has landed as well.
export function isConversationAuthoritative(
  state: Pick<ChatState, "conversationLoadState" | "conversationRevalidating">,
): boolean {
  return state.conversationLoadState === "ready" && !state.conversationRevalidating;
}

export interface ChatState {
  bots: Bot[];
  chats: Chat[];
  // The User's Groups, in record order.
  groups: Group[];
  // The Space's Users: a roster row names the owner of a shared Bot, and the
  // owner's details page names the Users a Bot may be shared with.
  users: User[];
  previews: Record<string, Preview>;
  activeChat: Chat | null;
  // A Group is a distinct Conversation kind. Only one of these is open.
  activeGroup: Group | null;
  messages: Message[];
  // Whether older Messages exist before the oldest loaded Message in the active Conversation.
  hasEarlierMessages: boolean;
  // Server cursor (`before_seq`) for fetching the next older page in the active Conversation.
  olderCursor: string | null;
  // Messages a deep link prepended ahead of the loaded page: unloaded history
  // may separate them from what follows, so the single-Chat timeline keeps
  // document grouping broken after them for this Conversation until it opens
  // or reloads another Conversation.
  detachedMessageIds: string[];
  // True while an older page is being fetched for the active Conversation.
  loadingEarlierMessages: boolean;
  // Monotonic tick bumped when a live Message arrives in the active Conversation,
  // allowing an open Group Thread to refresh without retaining non-root replies
  // in the Group stream.
  groupMessageVersion: number;
  // Monotonic tick bumped when `neha.group.state_changed` lands for the active
  // Group, allowing the Threads directory to refresh even when the Group's
  // aggregate status and active_runs already settled to the same values.
  groupStateVersion: number;
  // The visual load state of the open Conversation, aligned with the shared
  // bot-switch-cache contract. `conversationLoaded` is its compatibility
  // boolean, always written through `conversationLoadPatch`.
  conversationLoadState: ConversationLoadState;
  // The first authoritative Message and Card read for the open Conversation has
  // landed. A deep link may release a missing target only after this point.
  conversationLoaded: boolean;
  // A background read is refreshing the open Conversation while its cached
  // Messages stay visible.
  conversationRevalidating: boolean;
  // The last background refresh failed without discarding the cached content;
  // the view offers a persistent inline retry until a read succeeds.
  conversationRefreshFailed: boolean;
  // A user-initiated retry of the background refresh is in flight; the banner
  // button swaps its label for the spinner while this is true.
  conversationRefreshRetrying: boolean;
  // An auxiliary first-read (Files, approvals, credentials, Questions, or the
  // Bot/Group details) failed or timed out while the core Messages landed. The
  // Conversation stays ready; a later reconnect or re-entry reads the missing
  // pieces again.
  conversationAuxDegraded: boolean;
  // Whether the auxiliary reads for the open Conversation have all settled
  // (successfully or as a degraded miss). Focus and deep links wait for this
  // before deciding a Card is absent.
  conversationAuxSettled: boolean;
  files: Record<string, FileSummary>;
  // The active Chat's approval cards, oldest first: those still waiting and
  // the ones answered on this page.
  approvals: Approval[];
  // Each Approval's request cursor, kept apart from the card's last event
  // cursor so the stream can place the card where it was asked.
  approvalSeqs: Record<string, string>;
  // Each Approval's latest answer another client reported, by approval.
  approvalDecisions: Record<string, ApprovalDecision>;
  // Question Cards, by Question, with the record's answer or expiry.
  questions: Record<string, QuestionView>;
  // Every Group Approval this page knows, including the bounded projections
  // shown to members who are not the Acting User.
  groupApprovals: Record<string, GroupApproval[]>;
  // The active Chat's credential request cards, oldest first: those still
  // waiting and the ones answered on this page.
  credentials: VaultRequest[];
  // Each credential request's `neha.vault.requested` cursor, kept apart from
  // the card's last event cursor so the stream places the card chronologically
  // where it was asked.
  credentialSeqs: Record<string, string>;
  activeBot: Bot | null;
  activeComputer: Computer | null;
  // A command (upload or send) is in flight; the composer waits for it.
  submitting: boolean;
  // The followed Run's stop is on its way to the Space.
  stopping: boolean;
  // The followed Run waits; the Chat shows the place it holds.
  queue: RunProgress | null;
  // What each Chat is doing, from the Space's projection and the record's
  // live events. A Chat the record has not touched is idle.
  runs: Record<string, ChatRuns>;
  // The Chats, Groups, and Boards that have direct (L2) unread activity or a
  // manual-unread mark.
  unread: Record<string, boolean>;
  // Highest known Message `seq` per Conversation, used by "Mark as read" to
  // persist a `read_mark` watermark even for background Conversations.
  latestSeqs: Record<string, string>;
  // Highest known main-stream Message `seq` per Conversation (1:1 Chats and
  // Group roots only — never Thread replies), used when flushing visible main
  // stream reads.
  latestMainSeqs: Record<string, string>;
  // Highest known unread main-stream Message `seq` per Conversation (distinct
  // from Thread reply previews in `relevantPreviews`).
  mainUnreadSeq: Record<string, string>;
  // Persisted cold-start baseline cursor from `read_state_list`.
  readBaselineSeq: string | null;
  // Persisted read cursors by Conversation id (`conv`) or Thread key (`conv/thread`).
  readSeqs: Record<string, string>;
  // Conversations with unread main-stream (L2) activity.
  mainUnread: Record<string, boolean>;
  // Conversations or Threads explicitly marked unread by the User.
  manualUnread: Record<string, boolean>;
  // Conversations with an unread `@mention` of the signed-in User.
  mentionUnread: Record<string, boolean>;
  // Latest relevant unread Message preview per Conversation (e.g. a Thread
  // reply or `@mention` for a Group row).
  relevantPreviews: Record<string, RelevantPreview>;
  // Relevant unread Threads per Group/Board, keyed by `groupId -> threadId`.
  unreadThreads: Record<string, Record<string, UnreadThreadSummary>>;
  // The composer's draft for each Chat, by Chat. A draft is the client's own
  // state: the Space record holds no draft, and a File picked in the composer
  // belongs to none.
  drafts: Record<string, string>;
  // How many edits the User made to each Chat's draft. A send that sent nothing
  // puts its text back only while this count has not moved, so text the User
  // wrote since is never overwritten.
  draftEdits: Record<string, number>;
  // Replacing or removing an excerpt is independent of editing the question.
  draftQuotes: Record<string, { quote: ChatQuote | null; revision: number }>;
  // Thread drafts are keyed by "groupId/threadId". A Thread's own composer
  // keeps its text when the reader closes it or changes the panel layout, and
  // never borrows the Group draft or another Thread's draft.
  threadDrafts: Record<string, string>;
  threadDraftEdits: Record<string, number>;
  // Unsent answers to Questions, by Question id. Folding the dock or closing
  // the Thread keeps the chosen option and typed text; they never borrow a
  // Group or Thread draft.
  questionDrafts: Record<string, QuestionDraft>;
  // The approvals that still wait for the User, by approval. Each one is its
  // own entry, so a Chat with two of them needs two answers.
  pending: Record<string, Approval>;
  // The credential requests that still wait for the User, by request. Each one
  // is its own entry, so a Chat with two of them needs two answers.
  requests: Record<string, VaultRequest>;
  // The approval whose answer is on its way to the Space.
  deciding: string | null;
  // The credential request whose answer is on its way to the Space.
  answering: string | null;
  decidingQuestion: string | null;
  // Why a Run waits for the User's screen, by Run: its screen is held, or it
  // asked the User to take control. The record names each wait, so the page
  // can say why a Chat waits without reading it again.
  waits: Record<string, RunWait>;
  // The requests the Space's attention list last named as answerable for this
  // User. The selectors count from this table, not from a projection's
  // placeholder fields, so a Conversation read cannot take a count away.
  attention: AttentionIdentities;
  // Soft summons and blocked/failed Task requests the Space's attention list
  // last named for this User. They count toward the T1 title badge and render
  // through the message stream, Roster summaries, and waiting sheet.
  attentionSummons: SummonAttentionItem[];
  attentionTaskRequests: TaskRequestAttentionItem[];
  // The raw authoritative attention items attention_list last named. The triage
  // deck reads their creation/expiry metadata without re-deriving it.
  attentionItems: AttentionItem[];
  // The authoritative unmuted, undismissed T1 request count attention_list
  // answered. Null when the Space predates the field or has not answered yet.
  attentionWaitingRequests: number | null;
  // The notification-mute fact revision this attention projection was applied
  // at. A confirmed mute newer than this point postdates the projection and
  // may explain part of its stale explicit count; older facts were already
  // reflected by the Space and must not be subtracted twice.
  attentionProjectionRevision: number;
  // Monotonic count of applied attention projections. A digest trigger that
  // returned across a reconnect waits for this to move before judging the new
  // projection, so pre-disconnect cache never consumes the return.
  attentionGeneration: number;
  // Request keys this client answered locally, each with the projection
  // generation, request identity, and member set captured when the command
  // left. A cross-generation receipt deducts only while the newer total still
  // names the same valid request.
  attentionLocalHandled: Record<string, AttentionLocalHandled>;
  // Whether this Space answers the new attention fields. New Spaces omit a zero
  // waiting_requests, so this tells that zero apart from an older Space.
  attentionWaitingRequestsSupported: boolean;
  // Messages whose soft summon this client dismissed without replying. The
  // Space drops the summon from the attention list; this map keeps the quiet
  // "Handled" mark under the Message until a reply restores a plain bubble.
  handledSummons: Record<string, true>;
  // The recent unread Board Task outcomes the Space's attention_list last
  // named for this User. Empty when the User is caught up.
  recentOutcomes: BoardTaskOutcome[];
  // The Local Computers whose Neha needs an update, or has one available, as
  // the Space's attention_list last named them. Only the User's own machines.
  computerUpdates: ComputerUpdateNotice[];
  // Whether the authoritative attention list has answered at least once. A
  // digest opened before that answer must not be cleared by an empty page.
  attentionLoaded: boolean;
  // The Primary Bot's single digest card, when one is showing.
  digest: DigestCardState | null;
  // The takeover request whose answer is on its way to the Space.
  takeover: TakeoverPending | null;
  // The Bot details panel: the Bot on screen, the Computer it works on, the
  // Computers it may move to, the rules that hold it, the memory it keeps, and
  // the Users, skills, and MCP servers the panel names.
  pageBot: Bot | null;
  pageComputer: Computer | null;
  computers: Computer[];
  rules: Rule[];
  memories: MemoryList;
  pageUsers: User[];
  pageSkills: Skill[];
  pageMcps: McpServer[];
  pagePackages: InstalledPlugin[];
  pageComputeSupported: boolean;
  // The Automations tab's rows and the recent Firings it has read.
  standing: AutomationState;
  // The Space policies that change while a Chat is open: Personal Providers
  // and the Space-wide Automation pause.
  spacePolicy: SpacePolicyState;
}

export interface TakeoverPending {
  run: string;
  request: string;
  takeControl: boolean;
}

export type { QuestionDraft };

// The latest answer another client reported for an Approval, kept so a Board
// Task Thread can finish a Card it already shows after the waiting list stops
// naming it.
export interface ApprovalDecision {
  decided: boolean;
  lasting?: boolean;
  outgoingDraft?: OutgoingDraftValues;
}

export function emptyChatState(): ChatState {
  return {
    bots: [],
    chats: [],
    groups: [],
    users: [],
    previews: {},
    activeChat: null,
    activeGroup: null,
    messages: [],
    hasEarlierMessages: false,
    olderCursor: null,
    detachedMessageIds: [],
    loadingEarlierMessages: false,
    groupMessageVersion: 0,
    groupStateVersion: 0,
    conversationLoadState: "idle",
    conversationLoaded: false,
    conversationRevalidating: false,
    conversationRefreshFailed: false,
    conversationRefreshRetrying: false,
    conversationAuxDegraded: false,
    conversationAuxSettled: false,
    files: {},
    approvals: [],
    approvalSeqs: {},
    approvalDecisions: {},
    questions: {},
    groupApprovals: {},
    credentials: [],
    credentialSeqs: {},
    activeBot: null,
    activeComputer: null,
    submitting: false,
    stopping: false,
    queue: null,
    runs: {},
    unread: {},
    latestSeqs: {},
    latestMainSeqs: {},
    mainUnreadSeq: {},
    readBaselineSeq: null,
    readSeqs: {},
    mainUnread: {},
    manualUnread: {},
    mentionUnread: {},
    relevantPreviews: {},
    unreadThreads: {},
    drafts: {},
    draftEdits: {},
    draftQuotes: {},
    threadDrafts: {},
    threadDraftEdits: {},
    questionDrafts: {},
    pending: {},
    requests: {},
    deciding: null,
    answering: null,
    decidingQuestion: null,
    waits: {},
    attention: emptyAttentionIdentities(),
    attentionSummons: [],
    attentionTaskRequests: [],
    attentionItems: [],
    attentionWaitingRequests: null,
    attentionProjectionRevision: 0,
    attentionGeneration: 0,
    attentionLocalHandled: {},
    attentionWaitingRequestsSupported: false,
    handledSummons: {},
    recentOutcomes: [],
    computerUpdates: [],
    attentionLoaded: false,
    digest: null,
    takeover: null,
    pageBot: null,
    pageComputer: null,
    computers: [],
    rules: [],
    memories: emptyMemories(),
    pageUsers: [],
    pageSkills: [],
    pageMcps: [],
    pagePackages: [],
    pageComputeSupported: false,
    standing: emptyAutomations(),
    spacePolicy: emptySpacePolicy(),
  };
}

// Writes the one load state and its compatibility boolean together, so no
// caller can leave `conversationLoaded` disagreeing with the load state. A
// caller that starts or ends a background refresh names it with `revalidating`;
// ordinary load-state transitions clear the flag.
export function conversationLoadPatch(
  state: ConversationLoadState,
  revalidating = false,
): ConversationLoadPatch {
  return {
    conversationLoadState: state,
    conversationLoaded: state === "ready",
    conversationRevalidating: revalidating,
  };
}

// Writes the composer's draft for one Chat. The page keeps one per Chat, so a
// Chat the User leaves and returns to shows the text they left in it. An edit
// is the User's own: the count it moves is what a send that sent nothing reads
// to know the text moved on.
export function setDraft(setChat: ChatSetter, chatId: string, text: string, edited = false) {
  setChat((draft) => {
    draft.drafts[chatId] = text;
    if (edited) draft.draftEdits[chatId] = (draft.draftEdits[chatId] ?? 0) + 1;
  });
}

export function setDraftQuote(setChat: ChatSetter, chatId: string, quote: ChatQuote | null) {
  setChat((draft) => {
    const revision = (draft.draftQuotes[chatId]?.revision ?? 0) + 1;
    draft.draftQuotes[chatId] = { quote, revision };
  });
}

// Writes one Thread's reply draft. The Thread id belongs to one Group in this
// Space, but the Group is part of the key so removing a Group can drop exactly
// its drafts without reaching into another Conversation.
export function threadDraftKey(group: string, thread: string): string {
  return `${group}/${thread}`;
}

export function setThreadDraft(
  setChat: ChatSetter,
  group: string,
  thread: string,
  text: string,
  edited = false,
) {
  const key = threadDraftKey(group, thread);
  setChat((draft) => {
    draft.threadDrafts[key] = text;
    if (edited) draft.threadDraftEdits[key] = (draft.threadDraftEdits[key] ?? 0) + 1;
  });
}

export function setQuestionDraft(setChat: ChatSetter, question: string, draft: QuestionDraft) {
  setChat((state) => {
    state.questionDrafts[question] = draft;
  });
}

const UTC_ISO_RE = /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.(\d+))?Z$/;

// Compares two RFC3339 timestamps without losing sub-millisecond precision on
// canonical UTC timestamps (falling back to Date.parse for non-UTC offsets).
export function compareTimestamps(left: string, right: string): number {
  const a = UTC_ISO_RE.exec(left);
  const b = UTC_ISO_RE.exec(right);
  if (a && b) {
    const base = (a[1] ?? "").localeCompare(b[1] ?? "");
    if (base !== 0) return base;
    const fracA = (a[2] ?? "").padEnd(9, "0").slice(0, 9);
    const fracB = (b[2] ?? "").padEnd(9, "0").slice(0, 9);
    return fracA < fracB ? -1 : fracA > fracB ? 1 : 0;
  }
  const parsedA = Date.parse(left);
  const parsedB = Date.parse(right);
  if (!Number.isNaN(parsedA) && !Number.isNaN(parsedB)) {
    return parsedA < parsedB ? -1 : parsedA > parsedB ? 1 : 0;
  }
  return left < right ? -1 : left > right ? 1 : 0;
}

export function setPreview(setChat: ChatSetter, chatId: string, next: Preview) {
  setChat((draft) => {
    const current = draft.previews[chatId];
    if (current === next) return;
    if (current && next && "text" in current && "text" in next) {
      // A Card-only Message has no text to show, so the preview keeps its
      // card flag: the roster names the app instead of drawing a blank line.
      const card = next.card === true;
      if (
        current.text === next.text &&
        current.file === next.file &&
        (current.card === true) === card &&
        current.at === next.at
      )
        return;
      draft.previews[chatId] = { text: next.text, file: next.file, card, at: next.at };
      return;
    }
    if (current && next && "error" in current && "error" in next) return;
    draft.previews[chatId] = next;
  });
}

// Writes the File index a read answered with, touching only the Files whose
// content changed. A whole new record would tell the reader of one File that
// every File moved, and a Card that shows one File would load it again — its
// frame would be replaced and its app state lost — though nothing changed.
export function mergeFiles(setChat: ChatSetter, files: FileSummary[]) {
  const next = indexFiles(files);
  setChat((draft) => {
    for (const id of Object.keys(draft.files)) {
      if (!(id in next)) delete draft.files[id];
    }
    for (const [id, file] of Object.entries(next)) {
      const known = draft.files[id];
      if (known && sameJson(known, file)) continue;
      draft.files[id] = file;
    }
  });
}

// A Run the page heard about holds its Chat from now on.
export function holdRun(setChat: ChatSetter, chat: string, run: string, step: RunStep) {
  setChat((draft) => {
    const runs = draft.runs[chat] ?? { active: {}, last: null };
    draft.runs[chat] = runs;
    runs.active[run] = step;
  });
}

// The Space's word about a Run the page never saw an event for. It fills the
// projection in and never moves a Run the record already placed: a snapshot
// answer can be older than the events that landed since it was sent.
export function seedRun(setChat: ChatSetter, chat: string, run: string, step: RunStep) {
  setChat((draft) => {
    const runs = draft.runs[chat] ?? { active: {}, last: null };
    draft.runs[chat] = runs;
    if (runs.active[run] === undefined) runs.active[run] = step;
  });
}

// Remembers why a Run waits for the User's screen, or forgets the wait once
// it is over. Every wait is recorded, so the page reads one rather than
// guessing one from a Run's state.
export function setWait(setChat: ChatSetter, run: string, waiting: RunWait | null) {
  setChat((draft) => {
    if (waiting === null) delete draft.waits[run];
    else draft.waits[run] = waiting;
  });
}

// The active Runs each Conversation held before an authoritative read was
// sent. Only Runs in this snapshot may be retired by that answer; a Run a live
// event added while the read was in flight stays until a later read names it.
export type ActiveRunSnapshot = Record<string, ReadonlySet<string>>;

// Snapshots every Conversation's active Runs before a list read starts.
export function snapshotActiveRuns(runs: ChatState["runs"]): ActiveRunSnapshot {
  const snapshot: ActiveRunSnapshot = {};
  for (const [chat, entry] of Object.entries(runs)) {
    const active = Object.keys(entry.active);
    if (active.length > 0) snapshot[chat] = new Set(active);
  }
  return snapshot;
}

// Whether any Conversation still holds an active Run.
export function hasActiveRuns(runs: ChatState["runs"]): boolean {
  return Object.values(runs).some((entry) => Object.keys(entry.active).length > 0);
}

export interface ReconcileRunOptions {
  // A Chat's `active_run` names only the Run the Space follows; other Runs
  // may still be waiting, running, or queued siblings. A caller reading a
  // Chat list keeps those unless the Space says the Chat is idle or failed
  // with no active Run. A Group's `active_runs` names every active Run, so
  // its caller retires everything outside the list.
  preserveSiblings?: boolean;
}

// Reconciles one Conversation's active Runs against the Space's authoritative
// answer. Only Runs the page held before the read are retired; a Run that
// started while the read was in flight is never removed by an older answer.
// The Space's status also refreshes the Conversation's last outcome so a
// failed Chat is not left hidden behind a stale success and an idle Chat
// returns to its preview. Returns the retired Run ids so callers can clear
// their activities and follow.
export function reconcileChatRuns(
  setChat: ChatSetter,
  chat: string,
  authoritativeActiveRuns: Iterable<string>,
  knownBeforeRead: ReadonlySet<string> | undefined,
  serverStatus?: ChatStatus | null,
  options: ReconcileRunOptions = {},
): string[] {
  const authoritative = new Set(authoritativeActiveRuns);
  const known = knownBeforeRead ?? new Set<string>();
  const retired: string[] = [];
  setChat((draft) => {
    const runs = draft.runs[chat];
    for (const run of known) {
      if (authoritative.has(run)) continue;
      const inActive = runs !== undefined && run in runs.active;
      const inWaits = run in draft.waits;
      if (!inActive && !inWaits) continue;
      if (options.preserveSiblings === true && authoritative.size > 0) {
        // While the Chat waits, another waiting or running sibling is not
        // named by `active_run`. Once the Space says the Chat works, it has
        // no waiting Run at all, so only a queued successor may remain beside
        // the followed Run; stale waiting/running Runs are retired.
        const step = runs?.active[run];
        if (serverStatus === "waiting") continue;
        if (serverStatus === "working" && step === "queued") continue;
      }
      retired.push(run);
      delete draft.waits[run];
      if (runs) delete runs.active[run];
    }
    if (!runs) {
      if (serverStatus === "failed") {
        draft.runs[chat] = { active: {}, last: "failed" };
      }
      return;
    }
    if (serverStatus === "failed") runs.last = "failed";
    else if (serverStatus === "idle" && Object.keys(runs.active).length === 0) runs.last = null;
  });
  return retired;
}

// A Bot Message that arrived while another Chat was on screen is new activity
// for that Chat. Opening it answers the mark.
export function markUnread(setChat: ChatSetter, chat: string) {
  setChat((draft) => {
    draft.unread[chat] = true;
  });
}

// An approval that waits for the User, so the attention list can name it.
// Opening its Chat does not clear it: only the User's answer does.
export function rememberAttention(setChat: ChatSetter, approval: Approval) {
  setChat((draft) => {
    draft.pending[approval.approval] = approval;
  });
}

// An approval that was answered no longer needs attention.
export function forgetAttention(setChat: ChatSetter, approval: string | null) {
  if (!approval) return;
  setChat((draft) => {
    delete draft.pending[approval];
  });
}

// Every approval and credential request one Run waited for ends with it: a
// request ends when its run does, so its Card takes no answer. `cascade` names
// the Subagent Runs a stopped parent also ended in the same record batch, so
// their Cards leave with the parent instead of waiting for their end events.
export function forgetRunAttention(
  setChat: ChatSetter,
  run: string,
  cascade: readonly string[] = [],
) {
  setChat((draft) => {
    const ended = new Set([run, ...cascade]);
    const approvals = new Set<string>();
    for (const [id, waiting] of Object.entries(draft.pending)) {
      if (!ended.has(waiting.run)) continue;
      delete draft.pending[id];
      approvals.add(id);
    }
    // A Group's bounded projection names no Run, so it cannot match here; a
    // full Card in a Group map can, and an answered one keeps its result.
    // Cards hydrated from `approval_list` carry `decided: null` while still
    // waiting, so `!= null` distinguishes real answers from waiting cards.
    for (const [conversation, cards] of Object.entries(draft.groupApprovals)) {
      const kept = cards.filter(
        (card) => isAudienceApproval(card) || !ended.has(card.run) || card.decided != null,
      );
      if (kept.length === cards.length) continue;
      for (const card of cards) {
        if (!isAudienceApproval(card) && ended.has(card.run) && card.decided == null) {
          approvals.add(card.approval);
        }
      }
      draft.groupApprovals[conversation] = kept;
    }
    for (const card of draft.approvals) {
      if (ended.has(card.run) && card.decided == null) approvals.add(card.approval);
    }
    for (const id of approvals) delete draft.attention.approvals[id];
    for (const [id, question] of Object.entries(draft.questions)) {
      if (!ended.has(question.run)) continue;
      delete draft.attention.questions[id];
      if (!question.decision) question.closed = true;
    }
    for (const [id, request] of Object.entries(draft.requests)) {
      if (ended.has(request.run)) delete draft.attention.requests[id];
    }
    for (const endedRun of ended) delete draft.attention.takeovers[endedRun];
    draft.approvals = draft.approvals.filter(
      (card) => !ended.has(card.run) || card.decided != null,
    );
    draft.credentials = draft.credentials.filter(
      (card) => !ended.has(card.run) || isRequestAnswered(card),
    );
    for (const [id, request] of Object.entries(draft.requests)) {
      if (ended.has(request.run)) delete draft.requests[id];
    }
  });
}

// Puts a new approval card in the Chat, in the order the approvals arrived.
export function showApproval(setChat: ChatSetter, approval: Approval) {
  setChat((draft) => {
    if (approval.seq) draft.approvalSeqs[approval.approval] ??= approval.seq;
    if (draft.approvals.some((known) => known.approval === approval.approval)) return;
    draft.approvals.push(approval);
    draft.approvals.sort(byApproval);
  });
}

// Keeps the cursor of `approval.requested` for the cards a read lists. The
// card's own `seq` moves to the latest event for stale-event arbitration, so
// the stream reads the request place from this map instead.
export function rememberApprovalSeqs(setChat: ChatSetter, cards: readonly Approval[]) {
  setChat((draft) => {
    for (const card of cards) {
      if (card.seq) draft.approvalSeqs[card.approval] ??= card.seq;
    }
  });
}

// Records the User's answer on its card.
export function answerApproval(
  setChat: ChatSetter,
  approval: string,
  allow: boolean,
  seq?: string,
  lasting?: boolean,
  outgoingDraft?: OutgoingDraftValues,
) {
  setChat((draft) => {
    const known = draft.approvals.find((card) => card.approval === approval);
    if (known) {
      known.decided = allow;
      if (seq) known.seq = seq;
      if (lasting !== undefined) known.decidedLasting = lasting;
      if (outgoingDraft !== undefined) known.decided_outgoing_draft = outgoingDraft;
    }
    const waiting = draft.pending[approval];
    if (waiting) {
      waiting.decided = allow;
      if (seq) waiting.seq = seq;
      if (lasting !== undefined) waiting.decidedLasting = lasting;
      if (outgoingDraft !== undefined) waiting.decided_outgoing_draft = outgoingDraft;
    }
  });
}

export function showQuestion(setChat: ChatSetter, question: QuestionView) {
  setChat((draft) => {
    const known = draft.questions[question.question];
    if (!known) draft.questions[question.question] = { ...question };
    else {
      // A Message can arrive just before its requested event. Fill in the
      // request's authoritative input and metadata without replacing a newer
      // answer or outcome.
      known.input = question.input;
      if (known.call === "") known.call = question.call;
      if (known.acting === "") known.acting = question.acting;
      if (known.expires_at === null) known.expires_at = question.expires_at;
      if (question.direct !== undefined) known.direct = question.direct;
      if (question.can_answer !== undefined) known.can_answer = question.can_answer;
      if (question.waiting_on !== undefined) known.waiting_on = question.waiting_on;
      if (compareSeq(known.seq, question.seq) < 0) known.seq = question.seq;
    }
  });
}

export function decideQuestion(
  setChat: ChatSetter,
  question: string,
  decision: QuestionView["decision"],
  seq?: string,
) {
  setChat((draft) => {
    const known = draft.questions[question];
    if (known) draft.questions[question] = { ...known, decision, ...(seq ? { seq } : {}) };
  });
}

export function expireQuestion(setChat: ChatSetter, question: string, seq?: string) {
  setChat((draft) => {
    const known = draft.questions[question];
    if (known) draft.questions[question] = { ...known, expired: true, ...(seq ? { seq } : {}) };
  });
}

export function expireApproval(setChat: ChatSetter, approval: string, seq?: string) {
  setChat((draft) => {
    const known = draft.approvals.find((card) => card.approval === approval);
    if (known) {
      known.expired = true;
      if (seq) known.seq = seq;
    }
    for (const cards of Object.values(draft.groupApprovals)) {
      const card = cards.find((candidate) => candidate.approval === approval);
      if (card) {
        card.expired = true;
        if (seq && "run" in card) card.seq = seq;
      }
    }
    for (const [id, card] of Object.entries(draft.pending)) {
      if (id === approval) {
        card.expired = true;
        if (seq) card.seq = seq;
      }
    }
  });
}

export function expireRequest(setChat: ChatSetter, request: string, seq?: string) {
  setChat((draft) => {
    const known = draft.credentials.find((card) => card.request === request);
    if (known) {
      known.expired = true;
      if (seq) known.seq = seq;
    }
    const pending = draft.requests[request];
    if (pending) {
      pending.expired = true;
      if (seq) pending.seq = seq;
    }
  });
}

// Takes the Cards of the Chat on screen: what the Space lists for it, answered
// ones included, and the ones this page answered after the read was sent.
export function adoptChatCredentials(setChat: ChatSetter, requests: VaultRequest[]) {
  setChat((draft) => {
    for (const request of requests) {
      if (request.seq) draft.credentialSeqs[request.request] ??= request.seq;
    }
    draft.credentials = mergeCredentials(requests, draft.credentials);
  });
}

// A credential request that waits for the User, so the attention list can
// name it. Opening its Chat does not clear it: only the User's answer does.
export function rememberRequest(setChat: ChatSetter, request: VaultRequest) {
  setChat((draft) => {
    if (request.seq) draft.credentialSeqs[request.request] ??= request.seq;
    draft.requests[request.request] = request;
  });
}

// Puts a new credential request card in the Chat, in the order the requests
// arrived.
export function showCredential(setChat: ChatSetter, request: VaultRequest) {
  setChat((draft) => {
    if (request.seq) draft.credentialSeqs[request.request] ??= request.seq;
    if (draft.credentials.some((known) => known.request === request.request)) return;
    draft.credentials.push(request);
    draft.credentials.sort(byRequest);
  });
}
