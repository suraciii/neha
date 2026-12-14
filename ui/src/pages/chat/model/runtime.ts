import type { Accessor, Setter, StoreSetter } from "solid-js";
import { createEffect, createSignal, untrack } from "solid-js";
import type {
  Account,
  Approval,
  ApprovalAudienceView,
  ApprovalMode,
  AttentionListResult,
  Bot,
  BotCreateResult,
  BotPicture,
  BotResult,
  Card,
  CatalogVendor,
  Chat,
  ChatOpenResult,
  CommandArgs,
  Computer,
  Conversation,
  Decision,
  FileSummary,
  Group,
  GroupApproval,
  GroupPrincipal,
  GroupRole,
  InFlightMode,
  McpServer,
  MemoryList,
  Message,
  MessageRoute,
  Model,
  NotificationList,
  PlanRead,
  Preview,
  Provider,
  ProviderProtocol,
  QuestionDecision,
  QuestionDecisionResult,
  QuestionView,
  RecordEvent,
  ResponseMode,
  Rule,
  RunActivity,
  RunStatus,
  RunStopResult,
  RunView,
  RunWait,
  SendOutcome,
  SendResult,
  Skill,
  StandingWorkView,
  TakeoverDecision,
  ThinkingLevel,
  Usage,
  User,
  VaultDeclineResult,
  VaultEntry,
  VaultList,
  VaultRequest,
  VaultSubmission,
  VaultSubmitResult,
  SubagentListItem as WireSubagentListItem,
  SubagentStopResult as WireSubagentStopResult,
} from "@/shared/api";
import {
  ApiError,
  api,
  type Commands,
  isGroup,
  MAX_FILE_BYTES,
  MAX_FILE_LABEL,
  mediaTypeFor,
  ProtocolError,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  approvalAudience,
  approvalConversation,
  approvalRequested,
  byGroupApproval,
  isAudienceApproval,
  isWaitingApproval,
  mergeApprovals,
  mergeGroupApprovals,
} from "@/shared/lib/approvals";
import { compareBotIds, orderBots } from "@/shared/lib/domain";
import { messageFor, providerWriteError } from "@/shared/lib/errors";
import {
  nativeNotificationsAvailable,
  showNativeNotification,
  windowIsWatched,
} from "@/shared/lib/push";
import { isOlderSeq } from "@/shared/lib/seq";
import { isSoloOwnerContainer } from "@/shared/lib/soloContainer";
import { hasUsage, usageFrom } from "@/shared/lib/usage";
import type { CredentialSubmission } from "@/shared/lib/vault";
import {
  type CustomProviderInput,
  customProviderArguments,
  type ProviderConnectInput,
  vendorConnectArguments,
} from "@/shared/ui/ProviderConnectForm";
import { appContextFor, appContextKey } from "./appContext";
import { createBotPage } from "./botPage";
import { readCard } from "./cards";
import { computerCanControl } from "./computer";
import { isRequestAnswered, vaultRequested } from "./credentials";
import type { GroupEventHost } from "./groupEvents";
import { applyGroupBoardEvent } from "./groupEvents";
import { preserveMessages, previewOf, readAutomation, readHandoff } from "./messages";
import { createNotificationMutes } from "./notifications";
import { isPageEvent } from "./pages";
import { createPaneHandoff } from "./paneHandoff";
import type { FrozenChat } from "./panes";
import { createPresenceReporter } from "./presence";
import {
  applyQuestionEvent,
  mergeQuestions,
  type QuestionEvent,
  questionDecision,
  questionRequested,
} from "./questions";
import { LIVE_CARD_LIMIT, LIVE_CHAT_LIMIT, LIVE_MESSAGE_LIMIT, liveRetained } from "./reads";
import { createRunActivity } from "./runActivity";
import type { RunOutcome, RunStep } from "./runs";
import {
  actionOf,
  actionStatusOf,
  ended,
  failActivity,
  outcomeFrom,
  outcomeOf,
  planEntriesOf,
  rank,
  serverOf,
  stepOf,
  stopActivity,
  toolOf,
} from "./runs";
import {
  createChatSelectors,
  historyRun,
  isUnfinished,
  newestRequestRun,
  ownGroupRun,
  projectRuns,
} from "./selectors";
import { createStandingWorkRuntime } from "./standingRuntime";
import type { AttentionIdentities, ChatState } from "./store";
import {
  adoptChatCredentials,
  answerApproval,
  expireApproval,
  expireQuestion,
  expireRequest,
  forgetAttention,
  forgetRunAttention,
  holdRun,
  markUnread,
  mergeFiles,
  decideQuestion as recordQuestion,
  releaseRuns,
  rememberApprovalSeqs,
  rememberAttention,
  rememberRequest,
  seedRun,
  setDraft,
  setPreview,
  setWait,
  showApproval,
  showCredential,
  showQuestion,
} from "./store";
import { uploadFailure } from "./uploads";
import { type UsageAdoption, UsageLedger } from "./usage";

// The answer a full-access switch carries: the version of the risk the owner
// agreed to. A client that names an older one cannot widen a Bot's access.
const FULL_ACCESS_CONSENT = 1;

// Whether a command failed because the Space predates it. An older Space
// cannot name the command in its frame enum, so it rejects the frame before
// dispatch; the page then falls back to the reads that Space does have.
function isUnsupportedAttention(reason: unknown): boolean {
  if (!(reason instanceof Error)) return false;
  const code =
    "code" in reason && typeof (reason as { code?: unknown }).code === "string"
      ? (reason as { code: string }).code
      : "";
  return (
    code === "protocol" ||
    code === "not_found" ||
    code === "invalid_argument" ||
    code === "unsupported" ||
    /not valid json|unknown command|not supported|unsupported/i.test(reason.message)
  );
}

// Whether an event changed what a library view lists, or who may use it.
function isLibraryEvent(kind: string): boolean {
  return (
    kind.startsWith("neha.mcp.") ||
    kind.startsWith("neha.skill.") ||
    kind.startsWith("neha.plugin.") ||
    kind.startsWith("neha.bot.")
  );
}

// The shell views the chat's route callbacks name.
export type ChatView =
  | "chats"
  | "bot-overview"
  | "bots"
  | "plugins"
  | "boards"
  | "board"
  | "all-tasks"
  | "automations";

// A route step the chat asks the shell to record. The chat only opens a Chat or
// a Bot page, so it names those fields and no others.
export interface ChatRouteScreen {
  chat: string | null;
  view: ChatView;
  settings: boolean;
  search: boolean;
  section: null;
  bot: string | null;
}

// The one field of the phone's screen the chat reads before it opens a Chat.
export interface WrittenScreen {
  chat: string | null;
}

// Whether a whole-Vault read landed, failed, or was replaced by a newer read.
// Record events and Settings share the runtime's request generation, so an old
// answer cannot overwrite either source's newer data.
export type VaultRefreshResult = "ready" | "error" | "superseded";

// The Subagent command answers. `show` omits work content for a reader who is
// not the Acting User; the UI keeps that summary boundary instead of treating
// missing output as an empty result.
export interface SubagentItem {
  subagent: string;
  title: string;
  status: RunStatus;
  run?: string;
  can_stop?: boolean;
}

export interface SubagentDetail extends SubagentItem {
  run: string;
  acting: string;
  chat: string;
  started_at?: string | null;
  error?: string | null;
  steps: number;
  plan: number;
  can_stop?: boolean;
  output?: string | null;
}

// The Subagent roster and stop answers are generated from the Space's
// `subagent_list` and `subagent_stop` response types.
export type SubagentListItem = WireSubagentListItem;
export type SubagentStopResult = WireSubagentStopResult;

export async function readSubagent(commands: Commands, subagent: string): Promise<SubagentDetail> {
  return commands.command("subagent_show", { subagent });
}

export async function stopSubagent(
  commands: Commands,
  subagent: string,
): Promise<SubagentStopResult> {
  return commands.command("subagent_stop", { subagent });
}

export async function listSubagents(commands: Commands, chat: string): Promise<SubagentListItem[]> {
  const answer = await commands.command("subagent_list", {
    chat,
  });
  return answer.subagents;
}

// The app's record feed, owned by the app model: the one subscription, the
// cursor it resumes from, calibration, and the workspace load. The page gives
// the feed its event fold through `recordHooks` and calls it when it needs the
// Space's word.
export interface RecordPort {
  startFollowing(): Promise<void>;
  handleRecordEvent(event: RecordEvent): void;
  queueCalibrate(): void;
  loadWorkspace(selectTarget?: boolean): Promise<void>;
  setWorkspaceReadyHandler(handler: () => Promise<void>): void;
  shouldRestoreScreen(): boolean;
  resetSession(): void;
}

// What the shell hands the runtime.
export interface ChatRuntimeDeps {
  account: Accessor<Account | null>;
  adoptVaultEntries: (entries: VaultEntry[]) => void;
  chatState: ChatState;
  commands: Commands;
  errorText: Accessor<string | null>;
  isMobile: Accessor<boolean>;
  providers: Accessor<Provider[]>;
  // Created by the shell after this runtime, which gives the feed its fold: the
  // feed is read through a getter so construction order stays one way.
  record: () => RecordPort;
  readComputers: () => Promise<Computer[] | null>;
  remember: (screen: ChatRouteScreen, force?: boolean) => void;
  screenOf: (written: unknown) => WrittenScreen;
  setChatState: StoreSetter<ChatState>;
  setLibraryEvents: Setter<number>;
  setPeopleEvents: Setter<number>;
  setProviderEvents: Setter<number>;
  setComputerEvents: Setter<number>;
  setTaskEvents: Setter<number>;
  setBoardEvents: Setter<number>;
  setBoardContentEvents: Setter<number>;
  // Whether a conversation belongs to a standalone Board, so its Messages and
  // Files refresh the Board surfaces instead of a private Chat projection.
  isBoardConversation: (conversation: string) => boolean;
  // The open standalone Board id while the Board surface is visible, so its
  // active lease suppresses push notifications for that Board.
  activeBoardId?: Accessor<string | null>;
  // Whether a conversation is a private container whose only human member is
  // the acting User. A shell that knows a Board's membership answers it; the
  // runtime answers for Groups from the list it already holds.
  isSoloOwnerContainer?: (conversation: string, acting: string) => boolean;
  setView: (view: ChatView) => void;
  settingsOpen: Accessor<boolean>;
  searchOpen: Accessor<boolean>;
  updateChat: (patch: Partial<ChatState>) => void;
  updateSettings: (patch: {
    managing?: boolean;
    manageError?: unknown;
    inFlightMode?: InFlightMode;
    approvalMode?: ApprovalMode;
    vaultStatus?: "loading" | Exclude<VaultRefreshResult, "superseded">;
  }) => void;
  updateShell: (patch: {
    busy?: boolean;
    error?: unknown;
    models?: Model[];
    providers?: Provider[];
    readFailed?: boolean;
    workspace?: "opening" | "ready" | "failed";
  }) => void;
  view: Accessor<ChatView>;
}

// An older record may carry a key on a kind whose current payload no longer
// names it. The caller names the type it reads, so the value stays checked.
function retiredField<T>(
  data: object,
  key: string,
  guard: (value: unknown) => value is T,
): T | null {
  const value = (data as Record<string, unknown>)[key];
  return guard(value) ? value : null;
}

const isBoolean = (value: unknown): value is boolean => typeof value === "boolean";

export function createChatRuntime(deps: ChatRuntimeDeps) {
  const {
    account,
    adoptVaultEntries,
    chatState,
    commands,
    errorText,
    isMobile,
    providers,
    remember,
    screenOf,
    setChatState,
    setLibraryEvents,
    setPeopleEvents,
    setProviderEvents,
    setComputerEvents,
    setTaskEvents,
    setBoardEvents,
    setBoardContentEvents,
    isBoardConversation,
    activeBoardId,
    setView,
    record,
    settingsOpen,
    searchOpen,
    updateChat,
    updateSettings,
    updateShell,
    view,
  } = deps;

  const activeConversation = (): Conversation | null =>
    chatState.activeGroup ?? chatState.activeChat;
  const activeId = (): string | null => activeConversation()?.id ?? null;
  const isGroupConversation = (id: string) =>
    chatState.activeGroup?.id === id || chatState.groups.some((group) => group.id === id);
  // A lasting answer belongs to a private Chat, or to a Group/Board whose only
  // human member is the acting User. A shared container keeps one-time answers.
  const lastsInConversation = (id: string): boolean => {
    if (!isGroupConversation(id) && !isBoardConversation(id)) return true;
    const acting = account()?.id ?? "";
    if (acting === "") return false;
    const known = deps.isSoloOwnerContainer?.(id, acting);
    if (known !== undefined) return known;
    const group =
      chatState.activeGroup?.id === id
        ? chatState.activeGroup
        : chatState.groups.find((entry) => entry.id === id);
    return group !== undefined && isSoloOwnerContainer(group, acting);
  };

  // A Conversation is leased only while its Chat is the surface the User reads.
  // Settings, Search, libraries, and Bot details cover it; an active desktop
  // still reports activity, but names no Conversation so waiting pushes resume.
  const readsConversation = (chat: string) =>
    !settingsOpen() && !searchOpen() && view() === "chats" && activeId() === chat;
  const visibleConversation = (): string | null => {
    if (settingsOpen() || searchOpen()) return null;
    if (view() === "board") return activeBoardId?.() ?? null;
    const id = activeId();
    return id !== null && readsConversation(id) ? id : null;
  };

  const notifications = createNotificationMutes({
    commands,
    account,
    listMutes: () => commands.command("notification_list"),
  });
  const presence = createPresenceReporter({ commands, activeId: visibleConversation });
  let mutesLoaded = false;
  commands.onConnectionChange = (connected) => {
    presence.connectionChanged(connected);
    if (connected && mutesLoaded) void notifications.loadMutes();
  };
  commands.onComputerChanged = (computer) => {
    computerChangeGeneration += 1;
    void refreshComputer(computer);
  };
  // Opening a Conversation is a lease change of its own: report it now rather
  // than waiting for the next renewal tick.
  createEffect(
    () => visibleConversation(),
    (conversation) => void presence.report(conversation),
  );

  // The catalog belongs to first run, not to the shell's record: a slow or
  // failed directory read must not delay the workspace on a later reconnect.
  const [vendors, setVendors] = createSignal<CatalogVendor[]>([]);
  // A Provider write owns this while the command and the workspace read that
  // follows it are in flight. The shell's busy flag belongs to reads and is
  // cleared by whichever read finishes; the form must not depend on it alone.
  const [providerWriting, setProviderWriting] = createSignal(false);
  let vendorsRead = false;
  const botPage = createBotPage({
    commands: {
      // The Bot's own answer names its owner, and that decides the reads below.
      async read(id) {
        const shown = await commands.command("bot_show", { bot: id });
        const owner = shown.bot.owner === account()?.id;
        const [computers, models, rules, memories, users, skills, mcps] = await Promise.all([
          owner ? commands.command("computer_list") : Promise.resolve([] as Computer[]),
          owner ? commands.command("model_list") : Promise.resolve([] as Model[]),
          owner ? commands.command("rule_list", { bot: id }) : Promise.resolve([] as Rule[]),
          commands.command("memory_list", { bot: id }),
          commands.command("user_list"),
          owner ? commands.command("skill_list", {}) : Promise.resolve([] as Skill[]),
          owner ? commands.command("mcp_list") : Promise.resolve([] as McpServer[]),
        ]);
        return {
          page: {
            pageBot: shown.bot,
            pageComputer: shown.computer,
            computers,
            models,
            rules,
            pageUsers: users,
            pageSkills: skills,
            pageMcps: mcps,
          },
          memories,
        };
      },
      readMemories: (id) => commands.command("memory_list", { bot: id }),
      readRules: (id) => commands.command("rule_list", { bot: id }),
      // The page model narrows both halves of its write from the same
      // generated union; the transport's tuple overload cannot prove a generic
      // pair, so the adapter re-enters the checked surface with that pair.
      write: (name, args) => commands.commandWith(name, args),
    },
    pageBot: () => chatState.pageBot,
    viewer: () => account()?.id ?? null,
    updateChat,
    updateSettings,
    updateShell,
    refreshBots,
  });
  const { pageBotId } = botPage;
  // How many Page changes the record reported. A Page Card and an open Page
  // viewer re-read the Page they show when this moves, so another client's
  // save, rename, sharing change, or deletion reaches them without polling.
  // Every published Bot list snapshot moves this. A write can tell whether a
  // newer roster read answered while its own read failed.
  const [botsGeneration, setBotsGeneration] = createSignal(0);
  const [pageEvents, setPageEvents] = createSignal(0);
  // A Vault write or grant: the Credential Cards and the Vault workspace read
  // the entries again, wherever they are open.
  const [vaultEvents, setVaultEvents] = createSignal(0);
  // How many Files the record reported. A Bot's Library re-reads when this
  // moves, so a File the Bot delivers while the Library is open appears
  // without polling; the open Chat keeps refreshing as it always did.
  const [fileEvents, setFileEvents] = createSignal(0);
  const standingWork = createStandingWorkRuntime({
    commands,
    chatState,
    setChatState,
    pageBotId,
  });
  // The Card the User asked to see, an approval or a credential request, so its
  // Chat scrolls to it and gives it focus.
  const [focus, setFocus] = createSignal<string | null>(null);
  // The Bot's screen, open beside the Messages of the Chat on screen.
  const [screenOpen, setScreenOpen] = createSignal(false);
  // The User accepted a takeover request: the panel claims the screen once its
  // picture is live, and the page forgets the request once it holds it.
  const [takeoverClaim, setTakeoverClaim] = createSignal(false);
  // Only this client's own Take control creates an intent to withdraw. The
  // shared wait may say another client accepted; a bystander must not cancel
  // that acceptance just because its own Screen is unavailable.
  const [takeoverIntent, setTakeoverIntent] = createSignal<{
    run: string;
    request: string;
  } | null>(null);
  // A control capability lost while Take control is in flight withdraws the
  // acceptance after that answer lands, before the page can open a viewer the
  // Computer can no longer serve.
  const takeoverCancellation: { current: { run: string; request: string } | null } = {
    current: null,
  };
  // A screen belongs to one Bot on one Computer: another Chat, or the same Chat
  // moved to another Computer, closes the panel rather than showing a desktop
  // the Bot no longer works on.
  let screenComputer = "";
  createEffect(
    () =>
      `${activeId() ?? ""}/${chatState.activeComputer?.id ?? ""}/${chatState.activeComputer?.kind ?? ""}/${chatState.activeComputer?.screen === true}`,
    (key) => {
      if (key === screenComputer) return;
      screenComputer = key;
      setScreenOpen(false);
      setTakeoverClaim(false);
      setTakeoverIntent(null);
    },
  );
  // The Message a notification named, in the Chat it opened.
  const [focusMessage, setFocusMessage] = createSignal<string | null>(null);
  // The first signed-in paint waits only until the workspace names its initial
  // Conversation. Message, Card, and Run reads may still be in flight behind a
  // loading Chat; they must not hold the whole client on the Boot surface.
  let initialOpenReady: (() => void) | null = null;
  let vaultRequest = 0;
  let vaultRequestsRevision = 0;
  const vaultRequestRevisions = new Map<string, number>();
  // A takeover identity that changed while an attention read was in flight:
  // its newer answer wins over the older snapshot, whether it was confirmed or
  // withdrawn.
  let takeoverRevision = 0;
  const takeoverRevisions = new Map<string, number>();
  function beginInitialOpen(callback: () => void) {
    initialOpenReady = callback;
  }
  function finishInitialOpen() {
    const callback = initialOpenReady;
    initialOpenReady = null;
    callback?.();
  }
  let runGeneration = 0;
  // Moves when the signed-in session ends. A calibration that reads across a
  // sign-out must not write its answer into the next session.
  let sessionGeneration = 0;
  let navigationGeneration = 0;
  createEffect(
    () => `${view()}|${settingsOpen()}|${searchOpen()}`,
    (next, previous) => {
      if (previous === undefined || next === previous) return;
      navigationGeneration += 1;
    },
  );
  let computerChangeGeneration = 0;
  let refreshTimer: number | null = null;
  let refreshAgain = false;
  let previewLoad = 0;

  // The Run this page follows: the newest one it submitted, or the one its Chat
  // was already running when it opened. It only moves forward, queued → running,
  // and back to running once an approval it waited for is granted.
  let followed: { run: string; step: RunStep } | null = null;
  // The Run the page expects to follow, from the last word it has about the
  // Chat: the Space's, or a live event's. It is set before a read is sent, so a
  // read that is still on its way can tell that the page moved on.
  let expectedRun: string | null = null;
  // How many times the Run the page expects to follow changed. A read that is
  // still on its way carries the version it was sent with, and an answer that
  // arrives after the page moved on is dropped.
  let followVersion = 0;
  // Runs the record already reported finished: a late command result or answer
  // must not revive them.
  const settledRuns = new Set<string>();
  // One authoritative read per Run at a time. Startup calibration can name the
  // same Run while the Conversation's first read is still in flight; a later
  // calibration may name another Run and must be able to start immediately.
  const runReads = new Map<
    string,
    {
      promise: Promise<RunView>;
      planRead: PlanRead;
      owner: "restore" | "reconcile";
    }
  >();
  const runChangeListeners = new Set<() => void>();
  function readRun(key: string, run: string, owner: "restore" | "reconcile") {
    const existing = runReads.get(key);
    if (existing) return owner === "restore" ? existing : null;
    const planRead = beginPlanRead(run);
    const promise = commands.command("run_show", { run }, 10_000);
    const entry = { promise, planRead, owner };
    runReads.set(key, entry);
    // Remove the settled read before its awaiters continue. A terminal
    // restoreRun may immediately refresh the Chat, whose reconciliation must
    // be free to start a fresh read rather than await its own completed one.
    void promise.then(
      () => {
        if (runReads.get(key) === entry) runReads.delete(key);
      },
      () => {
        if (runReads.get(key) === entry) runReads.delete(key);
      },
    );
    return entry;
  }

  async function settleCurrentRun(generation: number) {
    while (true) {
      const current = activeConversation();
      if (!current || !isCurrentChat(current, generation)) return;
      const run = expectedRun;
      if (run === null) return;
      const version = followVersion;
      const pending = runReads.get(`${generation}:${version}:${run}`);
      if (!pending) return;
      let supersede!: () => void;
      const changed = new Promise<"superseded">((resolve) => {
        supersede = () => resolve("superseded");
      });
      const listener = () => supersede();
      runChangeListeners.add(listener);
      try {
        await Promise.race([pending.promise.catch(() => undefined), changed]);
      } finally {
        runChangeListeners.delete(listener);
      }
      if (expectedRun === run && followVersion === version) return;
    }
  }
  // Quiet Watcher checks named by RunQueued or RunView. Their later started,
  // Message, and finished events stay out of Chat state and unread marks.
  const quietRuns = new Set<string>();
  // The credential requests this page watched being answered. A read the Space
  // sent before the answer describes the record as it was then, so an answer
  // that lists one again must not put it back.
  const answeredRequests = new Set<string>();
  // Terminal events can arrive before their Card's list read. Keep the event
  // until the Card appears, then apply it over any older pending projection.
  const questionEvents = new Map<string, QuestionEvent>();
  const approvalEvents = new Map<string, { seq: string; decided?: boolean; expired?: boolean }>();
  const requestEvents = new Map<
    string,
    {
      seq: string;
      answer?: "saved" | "declined" | "granted";
      grantedEntry?: string;
      expired?: boolean;
    }
  >();
  // The Chat each Run this page heard about works in, from the events that name
  // both. A Run's end names no Chat, so the page remembers it here.
  const runChats = new Map<string, string>();
  // A Message in a Conversation this page has not read yet may be a Group's:
  // the record's snapshot can arrive before the Group list. A User Message
  // from someone else in such a Conversation defers its unread mark until the
  // calibration read names the Conversation's kind.
  const pendingUnknownUnread = new Set<string>();
  // A failed Group read must not grow this set without bound. The set already
  // keeps one entry per Conversation; the cap bounds the number of distinct
  // Conversations while the read keeps failing.
  const MAX_PENDING_UNKNOWN_UNREAD = 256;
  function rememberPendingUnknownUnread(chat: string): void {
    if (pendingUnknownUnread.has(chat)) return;
    if (pendingUnknownUnread.size >= MAX_PENDING_UNKNOWN_UNREAD) {
      const oldest = pendingUnknownUnread.values().next().value;
      if (oldest !== undefined) pendingUnknownUnread.delete(oldest);
    }
    pendingUnknownUnread.add(chat);
  }
  // The title a Subagent's parent gave it, so a later Approval card can name
  // the source without waiting for an approval read.
  const runTitles = new Map<string, string>();
  // The Subagent Runs the page knows. A snapshot's background list and a live
  // queue event register one, and its end retires it. The Chat's own state
  // machine never reads these Runs: a child working in the background must not
  // move the Chat's status, its Stop, or its Composer.
  const subagentRuns = new Set<string>();
  // The Thread root each Run belongs to. A Bot Message event may name only its
  // Run, so the request that started the Run supplies the missing Thread id.
  const runThreads = new Map<string, string>();
  // The Bot behind each Run, so a Group's parallel activity rows resolve their
  // own identity instead of borrowing one Group Bot.
  const runBots = new Map<string, string>();
  // The Space owns counting; this ledger only decides which authoritative
  // whole-Run total is newest and preserves it for duplicate cancelled reads.
  const usageLedger = new UsageLedger();
  // Usage refreshes are serialized per Run. Same-tick events share one read;
  // an event during a read requests exactly one follow-up after it settles.
  const usageRefreshes = new Map<string, { generation: number; again: boolean }>();
  const usageRefreshScheduled = new Map<string, number>();
  // The Cards the record named as it added Messages, by Message id, with the
  // Chat each belongs to. A read of the Chat may answer with a record older
  // than an event already heard, so a Card the page was told about survives
  // that answer.
  const liveCards = new Map<string, { chat: string; card: Card }>();
  // The Messages the record added live, by Message id. A read sent before the
  // record wrote one may answer without it, so the page keeps the Message whole
  // rather than only annotating the rows a read happens to return. Only the
  // open Chat's Messages are kept: no read of another Chat is on its way, and a
  // Message the page can never show again must not hold memory.
  const liveMessages = new Map<string, Message>();
  // The Chats whose Runs the page learned from a snapshot rather than from an
  // event. When such a Run ends, the Space's word is read once more.
  const seeded = new Set<string>();
  const runActivity = createRunActivity({
    activeId,
    runChatOf: (run) => runChats.get(run),
    botOf: (run) => runBots.get(run),
    usageOf: acceptedUsage,
  });
  const {
    activity,
    groupActivities,
    stoppedActivity,
    plans,
    setActivity,
    setGroupActivities,
    setStoppedActivity,
    updateGroupActivity: applyGroupActivity,
    noteStep,
    planOf,
    notePlan,
    beginPlanRead,
    applyPlanRead,
    forgetPlan,
    startAction,
    finishAction,
    finishStoppedAction,
    noteFile,
    adoptUsage,
    clearGroupActivities,
    reset,
  } = runActivity;

  // The values the Chat on screen shows now, kept for its view once the reader
  // leaves. The fields are replaced by the page, never mutated, so the view sees
  // exactly what it showed a moment ago.
  function leavingValues(): FrozenChat {
    return {
      bot: chatState.activeBot,
      chat: chatState.activeChat,
      group: chatState.activeGroup,
      groupApprovals: chatState.activeGroup
        ? [...(chatState.groupApprovals[chatState.activeGroup.id] ?? [])]
        : [],
      activities: Object.values(groupActivities()),
      groupWaitingOn: chatState.activeGroup ? groupWaitingOn(chatState.activeGroup) : undefined,
      computer: chatState.activeComputer,
      messages: [...chatState.messages],
      // The same File index object: replacing its identity would tell every
      // Card's own effect that its File changed, and a Card would reset the
      // state it is closing.
      files: chatState.files,
      approvals: [...chatState.approvals],
      questions: { ...chatState.questions },
      credentials: [...chatState.credentials],
      submitting: chatState.submitting,
      stopping: chatState.stopping,
      status: chatStatus(),
      queue: chatState.queue,
      busy: busyChat(),
      canStop: canStop(),
      activity: shownActivity(),
      stopped: stoppedActivity(),
      deciding: chatState.deciding,
      answering: chatState.answering,
      decidingQuestion: chatState.decidingQuestion,
      waiting: waitingOf(),
      waitingRun: waitingRunOf(),
      takeoverPending: chatState.takeover !== null,
      error: errorText(),
    };
  }

  // Whether a Chat carries an app whose document must answer the host's teardown
  // request before the Chat's view may leave.
  function hasApp(messages: Message[]): boolean {
    return messages.some((message) => message.card?.kind === "app");
  }

  const paneHandoff = createPaneHandoff({
    current: activeId,
    snapshot: () =>
      chatState.activeChat !== null && hasApp(chatState.messages) ? leavingValues() : null,
  });

  function noteRun(run: string, chat: string, bot?: string | null, title?: unknown) {
    if (!runChats.has(run)) runChats.set(run, chat);
    if (bot) runBots.set(run, bot);
    if (typeof title === "string" && title.length > 0) runTitles.set(run, title);
  }

  // One line of a Conversation's background projection.
  type BackgroundItem = NonNullable<Chat["background"]>[number];

  function isSubagentRun(run: string | null | undefined): boolean {
    return run !== null && run !== undefined && subagentRuns.has(run);
  }

  // Registers one Subagent Run. Its title is the one its parent gave it, kept
  // for the background line and for an Approval card that names the source
  // before the Space's own approval read answers.
  function noteSubagentRun(run: string, chat: string, title?: unknown, bot?: string | null) {
    subagentRuns.add(run);
    if (typeof title === "string" && title.length > 0) runTitles.set(run, title);
    if (chat.length > 0) noteRun(run, chat, bot);
  }

  function forgetSubagentRun(run: string) {
    subagentRuns.delete(run);
    runTitles.delete(run);
  }

  // Takes a Conversation snapshot's background list for the page's own record:
  // every Run it names is a Subagent, and a Run the page held for that
  // Conversation which the snapshot no longer lists has ended.
  function seedBackground(conversation: string, background: BackgroundItem[] | undefined) {
    if (!background) return;
    const listed = new Set(background.map((item) => item.run));
    for (const item of background) noteSubagentRun(item.run, conversation, item.title);
    for (const run of [...subagentRuns]) {
      if (runChats.get(run) === conversation && !listed.has(run)) forgetSubagentRun(run);
    }
  }

  function seedChats(chats: Chat[]) {
    for (const chat of chats) seedBackground(chat.id, chat.background);
  }

  function seedGroups(groups: Group[]) {
    for (const group of groups) seedBackground(group.id, group.background);
  }

  // Whether a Conversation's background line still names this Run. The line is
  // the page's last word that the Run is a Subagent: a Run whose start the page
  // missed is still recognized by its end or its card.
  function backgroundNamesRun(run: string): boolean {
    const lists = [
      chatState.activeChat?.background,
      chatState.activeGroup?.background,
      ...chatState.chats.map((chat) => chat.background),
      ...chatState.groups.map((group) => group.background),
    ];
    return lists.some((items) => (items ?? []).some((item) => item.run === run));
  }

  function isBackgroundRun(run: string | null | undefined): boolean {
    return isSubagentRun(run) || (run !== null && run !== undefined && backgroundNamesRun(run));
  }

  // Keeps one Conversation's Subagent line current wherever the page holds it:
  // the roster's copy, the open Conversation, and the Group list read the same
  // projection, so a header and its roster row never disagree.
  function updateBackground(
    conversation: string,
    update: (items: BackgroundItem[]) => BackgroundItem[],
  ) {
    const patch = <T extends { background?: BackgroundItem[] }>(item: T): T | null => {
      const items = item.background ?? [];
      const next = update(items);
      return next === items ? null : { ...item, background: next };
    };
    const chat = chatState.chats.find((known) => known.id === conversation);
    const group = chatState.groups.find((known) => known.id === conversation);
    const activeChat = chatState.activeChat?.id === conversation ? chatState.activeChat : null;
    const activeGroup = chatState.activeGroup?.id === conversation ? chatState.activeGroup : null;
    const chatsNext = chat ? patch(chat) : null;
    const groupsNext = group ? patch(group) : null;
    const chatNext = activeChat ? patch(activeChat) : null;
    const groupNext = activeGroup ? patch(activeGroup) : null;
    if (!chatsNext && !groupsNext && !chatNext && !groupNext) return;
    updateChat({
      ...(chatsNext
        ? { chats: chatState.chats.map((known) => (known.id === conversation ? chatsNext : known)) }
        : {}),
      ...(groupsNext
        ? {
            groups: chatState.groups.map((known) =>
              known.id === conversation ? groupsNext : known,
            ),
          }
        : {}),
      ...(chatNext ? { activeChat: chatNext } : {}),
      ...(groupNext ? { activeGroup: groupNext } : {}),
    });
  }

  // Whether one background state outranks another: a Run waiting for an answer
  // keeps the line while a newer turn queues behind it, and a working Run
  // outranks a queued one.
  function backgroundRank(status: string): number {
    if (status === "waiting") return 2;
    return status === "running" ? 1 : 0;
  }

  // A Subagent Run changes a Conversation's read-only background line without a
  // roster read. It touches nothing else: no Chat state machine path sees this
  // Run, so a child's start, wait, or failure never moves the Chat's own
  // status, Stop, Activity card, or Composer.
  function applyBackground(
    event: RecordEvent,
    data: Record<string, unknown>,
    chat: string | null,
    run: string | null,
  ) {
    if (!chat || !run) return;
    if (event.kind === "neha.run.finished") {
      updateBackground(chat, (items) => {
        const next = items.filter((item) => item.run !== run);
        return next.length === items.length ? items : next;
      });
      return;
    }
    const subagent = typeof data.subagent === "string" ? data.subagent : null;
    if (!subagent) return;
    const title =
      typeof data.subagent_title === "string" && data.subagent_title.length > 0
        ? data.subagent_title
        : null;
    const incoming: "running" | "queued" = event.kind === "neha.run.started" ? "running" : "queued";
    updateBackground(chat, (items) => {
      const existing = items.find((item) => item.subagent === subagent);
      // A started event carries no title: keep the one its queued event or the
      // snapshot gave it instead of falling back to a bare "Subagent".
      const kept = title ?? existing?.title ?? runTitles.get(run) ?? t("chat.subagent.label");
      const viewer = account()?.id;
      const canStop =
        existing?.can_stop ?? (viewer !== undefined && event.acting === viewer ? true : undefined);
      // A newer queued turn waits behind the Run the line already names: it
      // neither downgrades the state nor takes the line over.
      const keeps =
        existing !== undefined && backgroundRank(existing.status) > backgroundRank(incoming);
      const status = keeps && existing !== undefined ? existing.status : incoming;
      const named = keeps && existing !== undefined ? existing.run : run;
      if (
        existing !== undefined &&
        existing.title === kept &&
        existing.status === status &&
        existing.run === named &&
        existing.can_stop === canStop
      ) {
        return items;
      }
      return [
        ...items.filter((item) => item.subagent !== subagent),
        {
          subagent,
          title: kept,
          status,
          run: named,
          ...(canStop !== undefined ? { can_stop: canStop } : {}),
        },
      ];
    });
  }

  function setBackgroundStatus(run: string, status: "running" | "waiting") {
    const conversation = runChats.get(run);
    if (conversation === undefined) return;
    updateBackground(conversation, (items) => {
      if (!items.some((item) => item.run === run)) return items;
      return items.map((item) => (item.run === run ? { ...item, status } : item));
    });
  }

  // A Subagent Run's card belongs to no Group activity row: the Conversation
  // shows it only in the background line.
  function updateGroupActivity(
    run: string,
    update: (current: RunActivity | null) => RunActivity | null,
  ) {
    if (isSubagentRun(run)) return;
    applyGroupActivity(run, update);
  }

  // Holds one Run in the Conversation's own projection. A Subagent Run never
  // enters it: the header, the roster badge, Stop, and the Composer read the
  // main lane alone.
  function holdChatRun(chat: string, run: string, step: RunStep) {
    if (isSubagentRun(run)) return;
    holdRun(setChatState, chat, run, step);
  }

  function noteThreads(messages: Message[]) {
    for (const message of messages) {
      const thread = message.thread_id ?? message.id;
      for (const run of [message.run, ...(message.runs ?? [])]) {
        if (run) runThreads.set(run, thread);
      }
    }
  }

  // Counts what the live maps still keep, for the test hook below.
  function noteLiveRetention() {
    liveRetained.messages = liveMessages.size;
    liveRetained.chats = new Set([...liveMessages.values()].map((message) => message.chat)).size;
  }

  // Keeps the live maps within a bound: a read that never answers must not grow
  // them forever. The oldest event goes first, and an old Chat's Messages go
  // with it, because only the newest events can still be missing from a read
  // that is on its way.
  function trimLive() {
    while (liveMessages.size > LIVE_MESSAGE_LIMIT) {
      const oldest = liveMessages.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      liveMessages.delete(oldest);
      liveCards.delete(oldest);
    }
    while (liveCards.size > LIVE_CARD_LIMIT) {
      const oldest = liveCards.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      liveCards.delete(oldest);
    }
    const chats = new Set([...liveMessages.values()].map((message) => message.chat));
    if (chats.size > LIVE_CHAT_LIMIT) {
      const [oldestChat] = chats;
      for (const [id, message] of liveMessages) {
        if (message.chat === oldestChat) liveMessages.delete(id);
      }
      for (const [id, entry] of liveCards) {
        if (entry.chat === oldestChat) liveCards.delete(id);
      }
    }
    noteLiveRetention();
  }

  // Keeps one Message a read may still be missing.
  function keepLiveMessage(message: Message) {
    liveMessages.set(message.id, message);
    trimLive();
  }

  // Keeps one Card a read may still be missing for a Message it already has.
  function keepLiveCard(id: string, chat: string, card: Card) {
    liveCards.set(id, { chat, card });
    trimLive();
  }

  // The reader left a Chat, so no read of it is on its way: what the page kept
  // live for it retires with it.
  function forgetLiveChat(chat: string) {
    for (const [id, message] of liveMessages) {
      if (message.chat === chat) liveMessages.delete(id);
    }
    for (const [id, entry] of liveCards) {
      if (entry.chat === chat) liveCards.delete(id);
    }
    noteLiveRetention();
  }

  function forgetGroup(group: string) {
    pendingUnknownUnread.delete(group);
    const runs = new Set([
      ...Object.keys(chatState.runs[group]?.active ?? {}),
      ...[...runChats].filter(([, conversation]) => conversation === group).map(([run]) => run),
    ]);
    clearGroupActivities(runs);
    forgetLiveChat(group);
    setChatState((draft) => {
      draft.groups = draft.groups.filter((known) => known.id !== group);
      delete draft.groupApprovals[group];
      delete draft.previews[group];
      delete draft.unread[group];
      delete draft.runs[group];
      delete draft.drafts[group];
      delete draft.draftEdits[group];
      for (const [id, file] of Object.entries(draft.files)) {
        if (file.chat === group) delete draft.files[id];
      }
      for (const [id, approval] of Object.entries(draft.pending)) {
        if (approval.chat === group) delete draft.pending[id];
      }
      // The Conversation is gone: its Questions, credential requests, screen
      // waits, and on-screen Cards stop counting even before calibration runs.
      for (const [id, question] of Object.entries(draft.questions)) {
        if (question.chat === group) delete draft.questions[id];
      }
      for (const [id, request] of Object.entries(draft.requests)) {
        if (request.chat === group) delete draft.requests[id];
      }
      for (const run of runs) delete draft.waits[run];
      for (const kind of ["questions", "approvals", "requests", "takeovers"] as const) {
        for (const [id, conversation] of Object.entries(draft.attention[kind])) {
          if (conversation === group) delete draft.attention[kind][id];
        }
      }
      draft.credentials = draft.credentials.filter((card) => card.chat !== group);
      draft.approvals = draft.approvals.filter((card) => card.chat !== group);
    });
    for (const run of runs) {
      subagentRuns.delete(run);
      runChats.delete(run);
      runTitles.delete(run);
      runThreads.delete(run);
      runBots.delete(run);
      settledRuns.delete(run);
      forgetPlan(run);
    }
  }

  // Takes the Messages a read answered with, attaches the Cards the record
  // named, and appends the live Messages the answer predates. A stale read
  // therefore hides neither a Card nor a Message the page was already told
  // about: both arrive through the same live merge. A Message the answer now
  // carries needs no live copy, so that copy retires with this read.
  function withCards(chat: string, messages: Message[]): Message[] {
    const rows = new Map(messages.map((message) => [message.id, message]));
    const live = [...liveMessages.values()].filter(
      (message) => message.chat === chat && !rows.has(message.id),
    );
    const shown = live.length === 0 ? messages : [...messages, ...live];
    for (const id of rows.keys()) {
      liveMessages.delete(id);
      // A read that already names the Card no longer needs the event's copy.
      if (rows.get(id)?.card) liveCards.delete(id);
    }
    noteLiveRetention();
    if (liveCards.size === 0) return shown;
    return shown.map((message) => {
      if (message.card) return message;
      const kept = liveCards.get(message.id);
      return kept ? { ...message, card: kept.card } : message;
    });
  }

  // The Space is the only Usage authority. The client never adds step or reply
  // counters: RunView.usage is the whole-Run ledger total, and a null total on
  // an old record means Usage is unknown rather than zero. A snapshot adopts
  // that total only when its usage_seq is newer than the last one seen.
  function queueRunUsage(run: string) {
    const refreshing = usageRefreshes.get(run);
    if (refreshing) {
      refreshing.again = true;
      return;
    }
    if (usageRefreshScheduled.has(run)) return;
    const generation = runGeneration;
    usageRefreshScheduled.set(run, generation);
    queueMicrotask(() => {
      if (usageRefreshScheduled.get(run) !== generation) return;
      usageRefreshScheduled.delete(run);
      if (generation === runGeneration) void refreshRunUsage(run);
    });
  }

  async function refreshRunUsage(run: string) {
    const generation = runGeneration;
    const refresh = { generation, again: false };
    usageRefreshes.set(run, refresh);
    try {
      const view = await commands.command("run_show", { run }, 10_000);
      if (generation !== runGeneration) return;
      const adopted = usageLedger.adopt(run, view.usage_seq, view.usage);
      if (!adopted.accepted) return;
      adoptUsage(run, adopted.usage);
    } catch {
      // A failed read leaves the last authoritative total on screen.
    } finally {
      if (usageRefreshes.get(run) === refresh) {
        usageRefreshes.delete(run);
        if (refresh.again && refresh.generation === runGeneration) void refreshRunUsage(run);
      }
    }
  }

  // Reads the newest accepted total without adopting another sequence.
  function acceptedUsage(run: string): Usage | null {
    return usageLedger.adopt(run, undefined, null).usage;
  }

  // The Bot that owns the Chat a Run belongs to, when the page knows the Chat.
  function botOfChat(chat: string): string | null {
    if (chatState.activeChat?.id === chat && chatState.activeBot) return chatState.activeBot.id;
    return chatState.chats.find((known) => known.id === chat)?.bot ?? null;
  }

  // A Run that stood aside for a User's screen works again: the wait is over
  // and the Run holds its place in the Chat's projection while it works.
  function resumeScreenWait(run: string) {
    if (isSubagentRun(run)) {
      setBackgroundStatus(run, "running");
      return;
    }
    setWait(setChatState, run, null);
    const owner = runChats.get(run) ?? activeId();
    if (owner === null) return;
    if (isFollowing(run)) {
      resumeRun(run);
      return;
    }
    holdChatRun(owner, run, "running");
  }

  // A Run the record shows working has no wait. A control release can land
  // between the Bot's yield check and the record of its wait, and the Space
  // resumes the Run without writing another wait event; the next word about
  // the Run settles what the page kept.
  function settleRacedWait(run: string) {
    if (isSubagentRun(run)) return;
    if (chatState.waits[run] === undefined) return;
    setWait(setChatState, run, null);
    const owner = runChats.get(run) ?? null;
    if (owner === null) return;
    if (followed?.run === run && followed.step === "waiting") {
      resumeRun(run);
      return;
    }
    holdChatRun(owner, run, "running");
  }

  // A Run the page heard about ended. The Chat keeps whatever else holds it:
  // a Run still waiting or working outranks one that ended.
  function endRun(chat: string | undefined, run: string, outcome: RunOutcome) {
    if (!chat) return;
    if (isSubagentRun(run)) {
      forgetSubagentRun(run);
      return;
    }
    setWait(setChatState, run, null);
    setChatState((draft) => {
      const runs = draft.runs[chat] ?? { active: {}, last: null };
      draft.runs[chat] = runs;
      delete runs.active[run];
      runs.last = outcome.failed ? "failed" : outcome.stopped ? "stopped" : "succeeded";
      for (const question of Object.values(draft.questions)) {
        if (question.run === run && !question.decision && !question.expired) question.closed = true;
      }
    });
    updateGroupActivity(run, () => null);
    // A snapshot names one Run for a Chat. Now that it ended, the Space's word
    // is read once more before the page decides the Chat has nothing left. The
    // write above is staged, not committed, so the page reads the projection
    // with this Run already taken out of it.
    const held = Object.keys(chatState.runs[chat]?.active ?? {}).some((id) => id !== run);
    if (seeded.has(chat) && !held) {
      seeded.delete(chat);
      record().queueCalibrate();
    }
  }

  // Whether the Chat on screen still belongs to this piece of work.
  function isCurrentChat(chat: Conversation, generation: number): boolean {
    return generation === runGeneration && activeId() === chat.id;
  }

  function isFollowing(run: string): boolean {
    return followed?.run === run;
  }

  // The Run the Chat on screen still works or waits in while the page follows a
  // newer queued Run. A working Run outranks one that only waits: the waiting
  // Run already holds no place in the Bot's queue. Its activity stays on screen
  // and Stop ends it. The Chat's own projection names it, so a queue rollover —
  // the Run ahead ends and the next one starts — moves the target without a
  // pointer to maintain. A Group projection holds other members' Runs, which
  // this page must not stop, so only a Chat's queue names a predecessor.
  function workingPredecessor(): string | null {
    const run = followed?.run;
    const chat = activeId();
    if (!run || !chat || chatState.activeGroup) return null;
    if (isSubagentRun(run)) return null;
    const active = chatState.runs[chat]?.active;
    if (!active) return null;
    if (active[run] !== "queued") return null;
    let waiting: string | null = null;
    for (const [candidate, step] of Object.entries(active)) {
      if (candidate === run) continue;
      if (isSubagentRun(candidate)) continue;
      if (step === "running") return candidate;
      if (step === "waiting" && waiting === null) waiting = candidate;
    }
    return waiting;
  }

  // Whether the page keeps this Run's work on screen: the followed Run, a Run
  // in the Group it reads, or the Run a queued follow waits behind.
  function keepsRun(run: string): boolean {
    if (isSubagentRun(run)) return false;
    if (isFollowing(run)) return true;
    if (chatState.activeGroup !== null && runChats.get(run) === activeId()) return true;
    return run === workingPredecessor();
  }

  // What the page shows for a Run it knows nothing else about yet.
  function initialActivity(run: string): RunActivity {
    return {
      run,
      bot: runBots.get(run) ?? null,
      step: 0,
      actions: [],
      plan: planOf(run),
      files: [],
      error: null,
      usage: acceptedUsage(run),
    };
  }

  // Follows one Run and shows the furthest state the page knows for it.
  function followRun(run: string, step: RunStep, position?: number) {
    if (isSubagentRun(run)) return;
    if (settledRuns.has(run)) return;
    expectRun(run);
    followed = { run, step };
    setChatState((draft) => {
      draft.queue = step === "queued" ? { status: "queued", position } : null;
    });
    // The Chat works on this Run now, whatever else it holds.
    const chat = activeConversation();
    if (chat) holdChatRun(chat.id, run, step);
    // A plan the page already heard about belongs to the card from its first
    // render, so reopening a Run on screen does not flash an empty plan.
    const initial = initialActivity(run);
    setActivity((current) => (current?.run === run ? current : initial));
    updateGroupActivity(run, (current) => current ?? initial);
    // The Chat's working Run is what the queued Run waits behind: keep its card
    // from the first render, so it shows before its next action lands.
    if (step === "queued") {
      const predecessor = workingPredecessor();
      if (predecessor) {
        updateGroupActivity(predecessor, (current) => current ?? initialActivity(predecessor));
      }
    }
  }

  // Moves the followed Run forward: queued, then running, then waiting. An
  // answer older than the record cannot move it back, and a better place for
  // the same wait still shows.
  function advanceRun(run: string, step: RunStep, position?: number) {
    if (isSubagentRun(run)) return;
    if (settledRuns.has(run)) return;
    const current = followed;
    if (!current) {
      followRun(run, step, position);
      return;
    }
    if (current.run !== run || rank(current.step) > rank(step)) return;
    if (current.step === step) {
      // The same wait, a better place.
      if (step === "queued") updateChat({ queue: { status: "queued", position } });
      return;
    }
    followRun(run, step, position);
  }

  // Lets a waiting Run work again once its approval was granted. Only a
  // decision does this; a late answer about the record cannot.
  function resumeRun(run: string) {
    if (isSubagentRun(run)) return;
    if (settledRuns.has(run) || followed?.run !== run || followed.step !== "waiting") return;
    followRun(run, "running");
  }

  function clearFollowed() {
    const previous = followed?.run;
    followed = null;
    expectRun(null);
    setActivity(null);
    if (previous) updateGroupActivity(previous, () => null);
    updateChat({ queue: null });
  }

  // The Run the page expects to follow changed. Every change counts, so a read
  // that is still on its way can tell from its answer that the page moved on.
  function expectRun(run: string | null) {
    if (expectedRun === run) return;
    expectedRun = run;
    followVersion += 1;
    for (const listener of runChangeListeners) listener();
  }

  // The Space names a Run other than the one the page follows: the page follows
  // the one it names. The old follow goes, and with it the card that showed its
  // work and the place the page held in the queue. The Run itself keeps its
  // place in the Chat's projection: it still works, and the Chat stays busy
  // until it ends or the Space says the Chat is idle. A Chat the Space names no
  // Run for keeps whatever it holds: the page reads its history, and its status
  // is the Space's word.
  function followNamed(run: string | null | undefined) {
    const named = run ?? null;
    if (!named || expectedRun === named) return;
    if (isSubagentRun(named)) return;
    expectRun(named);
    followed = null;
    updateChat({ queue: null });
    setActivity(null);
  }

  // A Group's bounded Cards name no Run, so a Run's end cannot match them by
  // id. Only the Space's attention answer can say whether one closed; both the
  // ordinary and the Subagent end paths ask for that read.
  function reconcileGroupAudience(run: string) {
    const owner = runChats.get(run);
    if (
      owner !== undefined &&
      chatState.groups.some((group) => group.id === owner) &&
      (chatState.groupApprovals[owner] ?? []).some(isAudienceApproval)
    ) {
      queueAttentionRefresh();
    }
  }

  // The record says this Run ended. Only the Run still followed may settle the
  // Chat: a late answer about an earlier Run must not drop a newer one.
  function finishFollowing(
    run: string,
    outcome: RunOutcome = { failed: false, stopped: false, error: null },
    usage: Usage | null = null,
  ) {
    settledRuns.add(run);
    const wasFollowing = isFollowing(run);
    if (wasFollowing) {
      followed = null;
      // The Run the page expected is over, so it expects none.
      expectRun(null);
    }
    const chat = activeConversation();
    endRun(chat?.id, run, outcome);
    forgetRunAttention(setChatState, run);
    // The plan belongs to the Run and goes with it. A failed card keeps the copy
    // it already showed, so the page reads the map's last word before forgetting
    // the entry.
    const plan = planOf(run);
    forgetPlan(run);
    if (!wasFollowing) return;
    if (chatState.activeGroup && !outcome.failed) {
      setGroupActivities((current) => {
        if (!(run in current)) return current;
        const next = { ...current };
        delete next[run];
        return next;
      });
    }
    const current = activity()?.run === run ? activity() : (groupActivities()[run] ?? activity());
    updateChat({ queue: null });
    // A failed Run keeps one line in the stream, with its reason behind it; a
    // stopped Run keeps a quiet line that says so; a Run that answered leaves
    // its reply Message in place.
    if (outcome.failed) {
      setActivity(failActivity(current, run, outcome.error, plan, usage));
      updateGroupActivity(run, (known) => failActivity(known, run, outcome.error, plan, usage));
    } else if (outcome.stopped) {
      setStoppedActivity(stopActivity(current, run, plan, usage));
      setActivity(null);
    } else {
      setActivity(null);
    }
  }

  // Applies one record answer about the followed Run. The caller always asks
  // about that Run, so a finished answer settles the Chat.
  function applyRunView(view: RunView, sent?: PlanRead) {
    if (isBackgroundRun(view.id) || view.subagent) {
      if (expectedRun === view.id) expectRun(null);
      forgetPlan(view.id);
      return;
    }
    if (view.quiet) {
      quietRuns.add(view.id);
      if (expectedRun === view.id) expectRun(null);
      forgetPlan(view.id);
      return;
    }
    const adopted = usageLedger.adopt(view.id, view.usage_seq, view.usage);
    if (view.status === "queued") advanceRun(view.id, "queued", view.position);
    else if (view.status === "running") advanceRun(view.id, "running");
    else if (view.status === "waiting") advanceRun(view.id, "waiting");
    else finishFollowing(view.id, outcomeOf(view.status, view.error), adopted.usage);
    // A reopened Chat shows what the Run already did: its recorded steps and
    // actions, which the events of a Run the page never saw cannot tell. A Run
    // that answered leaves its reply in the stream instead.
    if (view.status !== "succeeded")
      restoreActivity(view, view.status === "failed" ? (view.error ?? null) : null, sent, adopted);
  }

  // Puts the recorded steps, actions, and plan of one Run into its activity card.
  function restoreActivity(
    view: RunView,
    error: string | null = null,
    sent?: PlanRead,
    adopted: UsageAdoption = usageLedger.adopt(view.id, view.usage_seq, view.usage),
  ) {
    if (isBackgroundRun(view.id) || view.subagent) return;
    const steps = view.steps ?? [];
    const usage = adopted.usage;
    const actions = (view.actions ?? []).map((action) => ({
      action: action.id,
      step: action.step,
      tool: action.tool,
      server: action.server ?? null,
      computer: action.computer ?? null,
      status: actionStatusOf(action.status),
      error: action.error ?? null,
      image: action.image ?? null,
    }));
    // An unfinished Run's plan also fills the Chat list badge, so its read
    // adopts the list unless a newer word or read landed in the meantime. A
    // finished Run's card reads this answer itself.
    if (sent && isUnfinished(view.status)) applyPlanRead(view.plan ?? [], sent);
    const plan = plans()[view.id] ?? view.plan ?? [];
    // A Run that failed before its first step has no steps and no actions to
    // restore, but it still has its plan and its reason to show. A stopped Run
    // shows its row even when it did nothing at all.
    const stopped = view.status === "cancelled";
    if (
      steps.length === 0 &&
      actions.length === 0 &&
      !error &&
      plan.length === 0 &&
      !stopped &&
      !hasUsage(usage)
    ) {
      return;
    }
    const restore = (current: RunActivity | null): RunActivity => {
      const mine = current?.run === view.id ? current : null;
      // Each action keeps its own place in the card, so a newer word about one
      // replaces it there: the card names an action once.
      const merged = mine ? mine.actions.map((entry) => ({ ...entry })) : [];
      for (const action of actions) {
        const known = merged.find((entry) => entry.action === action.action);
        // A newer word about an action wins, but only a finished one: a Run the
        // Space compacted can name an action unknown, and an answer that reads
        // older than the record must not put a finished action back to work.
        if (!known) merged.push(action);
        else if (ended(action.status)) merged[merged.indexOf(known)] = action;
      }
      return {
        run: view.id,
        bot: view.bot,
        step: steps.reduce((highest, step) => Math.max(highest, step.index), mine?.step ?? 0),
        actions: merged,
        plan: plan.map((entry) => ({ ...entry })),
        files: mine ? mine.files : [],
        error: error ?? mine?.error ?? null,
        usage: usageLedger.restore(adopted, mine?.usage ?? null),
        stopped,
      };
    };
    if (stopped) setStoppedActivity(restore(null));
    else {
      setActivity(restore);
      updateGroupActivity(view.id, (current) => restore(current));
    }
  }

  // The Chat list owns roster order and the availability mark. Publishing it
  // also updates the open Chat, whose Bot may have left the usable Bot list.
  function publishChatList(chats: Chat[]): Chat | undefined {
    const ordered = [...chats].sort((left, right) => compareBotIds(left.id, right.id));
    // A list snapshot names every Subagent working in each Chat: the page takes
    // those Runs into its own record before anything reads them.
    seedChats(ordered);
    const current = chatState.activeChat;
    const refreshed = current === null ? undefined : ordered.find((chat) => chat.id === current.id);
    updateChat({
      chats: ordered,
      ...(refreshed === undefined ? {} : { activeChat: refreshed }),
    });
    if (refreshed?.bot_usable === false) {
      setScreenOpen(false);
      updateChat({ activeBot: null, activeComputer: null });
    }
    return refreshed;
  }

  // A regrant makes the same Chat usable again. Its Bot details return through
  // the authorized BotShow path; until that answer lands the carried identity
  // keeps the header readable.
  async function restoreActiveBot(chat: Chat) {
    const generation = runGeneration;
    try {
      const shown = await commands.command("bot_show", { bot: chat.bot });
      if (
        generation !== runGeneration ||
        chatState.activeChat?.id !== chat.id ||
        chatState.activeChat?.bot_usable === false
      ) {
        return;
      }
      updateChat({
        activeBot: shown.bot,
        activeComputer: shown.computer,
        activeChat: shown.chat ?? chatState.activeChat,
      });
      if (shown.chat) seedBackground(shown.chat.id, shown.chat.background);
    } catch {
      // A failed restore leaves the carried Chat identity in place.
    }
  }

  // Reads the Space's word again after a snapshot: what every Chat is doing,
  // and every approval and credential request that still waits. This calibrates
  // the whole attention list, not only the Chat on screen, because the events a
  // page missed can leave an answer waiting in any Chat.
  async function calibrate() {
    const session = sessionGeneration;
    try {
      let chats: Chat[];
      try {
        chats = await commands.command("chat_list");
      } catch {
        // A read that failed leaves the replayed events as the answer.
        return;
      }
      if (session !== sessionGeneration) return;
      const refreshed = publishChatList(chats);
      if (
        refreshed !== undefined &&
        refreshed.bot_usable !== false &&
        chatState.activeBot === null
      ) {
        await restoreActiveBot(refreshed);
        if (session !== sessionGeneration) return;
      }
      let groups: Group[] = [];
      let groupsRead = false;
      try {
        groups = await commands.command("group_list");
        if (session !== sessionGeneration) return;
        seedGroups(groups);
        updateChat({ groups: [...groups].sort((left, right) => left.id.localeCompare(right.id)) });
        groupsRead = true;
      } catch {
        // A failed Group read leaves the live membership events as the answer.
        // Its emptiness is not the Space saying the User left every Group.
      }
      // A resumed snapshot can carry a Group Message before the Group list.
      // Now that the kind is known, an unread mark deferred for an unread
      // Conversation can be applied; a Chat keeps the private-Chat rule.
      if (groupsRead) {
        for (const id of pendingUnknownUnread) {
          if (groups.some((group) => group.id === id) && !readsConversation(id)) {
            markUnread(setChatState, id);
          }
        }
        pendingUnknownUnread.clear();
      }
      // A reset closes the socket and rejects its waiters; issuing the next
      // read here would reconnect the signed-out page before the stale-write
      // check below could stop it.
      if (session !== sessionGeneration) return;
      // The Space's word about each Chat becomes part of the page's own
      // projection of Runs, so a Run the page never saw an event for still
      // counts: its Chat waits while it waits, and its end lands on the Chat it
      // belongs to. A Run the page already heard end is not put back to work:
      // an answer about the record as it was does not unmake the User's news.
      for (const chat of chats) {
        const run = chat.active_run;
        if (!run || settledRuns.has(run)) continue;
        noteRun(run, chat.id);
        // The Space's answer about a screen wait is the authority for a Chat
        // the page has not read: it names the Run and why it waits, and a Run
        // it no longer says waits keeps none.
        setWait(setChatState, run, chat.waiting ?? null);
        if (chat.status !== "working" && chat.status !== "waiting") continue;
        seedRun(setChatState, chat.id, run, chat.status === "waiting" ? "waiting" : "running");
        seeded.add(chat.id);
      }
      // A Group snapshot names every Run it follows, including Runs whose
      // diagnostics belong to another member. They contribute to the Group's
      // aggregate state without becoming readable or stoppable here.
      for (const group of groups) {
        for (const summary of group.active_runs) {
          if (settledRuns.has(summary.run)) continue;
          noteRun(summary.run, group.id, summary.bot);
          seedRun(
            setChatState,
            group.id,
            summary.run,
            summary.status === "waiting"
              ? "waiting"
              : summary.status === "queued"
                ? "queued"
                : "running",
          );
          seeded.add(group.id);
        }
      }
      // The read cannot answer for a request that landed while it was in
      // flight. Only what the page held before the read is retired by it; an
      // item a live event added meanwhile stays until a later read settles it.
      const knownQuestions = new Set(Object.keys(chatState.questions));
      const knownTakeovers = new Set(
        Object.entries(chatState.waits)
          .filter(([, wait]) => wait.reason === "takeover" && wait.answer !== "not_now")
          .map(([run]) => run),
      );
      // The identities the page held before this read. A write-back only
      // retires these; an id a concurrent read added while the answer was in
      // flight stays until a later authoritative answer names or retires it.
      const knownAttention = {
        questions: new Set(Object.keys(chatState.attention.questions)),
        approvals: new Set(Object.keys(chatState.attention.approvals)),
        requests: new Set(Object.keys(chatState.attention.requests)),
        takeovers: new Set(Object.keys(chatState.attention.takeovers)),
      };
      // The global revision at the moment this read began. Comparing against it
      // catches a confirmation or withdrawal of any Run during the read,
      // including one that was already withdrawn before the read and therefore
      // kept an old per-Run value.
      const startTakeoverRevision = takeoverRevision;
      const takeoverChanged = (run: string) =>
        (takeoverRevisions.get(run) ?? 0) > startTakeoverRevision;
      // A Vault refresh may land while the attention answer is on its way; the
      // revision snapshot must predate the await so that refresh's new request
      // is not pruned by a read that never saw it.
      const sentRequestRevisions = new Map(
        Object.keys(chatState.requests).map((id) => [id, vaultRequestRevisions.get(id) ?? 0]),
      );
      if (attentionUnsupported) {
        await calibrateLegacy(groups, session);
        return;
      }
      let attention: AttentionListResult;
      try {
        // One read names every request that waits for this User in every Chat
        // and Group, so calibration hydrates one authoritative list instead of
        // joining per-Conversation reads that miss the ones never opened.
        attention = await commands.command("attention_list", undefined, undefined, undefined, {
          certainOnFrameError: true,
        });
      } catch (reason) {
        if (session !== sessionGeneration) return;
        if (isUnsupportedAttention(reason)) {
          attentionUnsupported = true;
          await calibrateLegacy(groups, session);
          return;
        }
        // A transient failure keeps the Runs hydrated above and the page's
        // event state; only an answer from the Space may retire them.
        if (activeConversation()) await refreshActive(activeConversation()!, runGeneration);
        return;
      }
      if (session !== sessionGeneration) return;
      const items = attention.items;
      // The one authoritative list hydrates every projection the attention
      // entries, the waiting-Bot count, and the title read. Each item also
      // places its Run, so a request in a Conversation the page never opened
      // still shows its roster row waiting.
      const fullCards: Approval[] = [];
      const listedQuestions: QuestionView[] = [];
      const listedRequests: VaultRequest[] = [];
      const groupCards = new Map<string, GroupApproval[]>();
      const boardCardIds = new Set<string>();
      for (const item of items) {
        if (item.approval) {
          if ("chat" in item.approval) fullCards.push(item.approval);
          if (item.conversation_kind === "group" || item.conversation_kind === "board") {
            const cards = groupCards.get(item.conversation) ?? [];
            cards.push(item.approval);
            groupCards.set(item.conversation, cards);
            if (item.conversation_kind === "board") boardCardIds.add(item.conversation);
          }
        }
        if (item.question) listedQuestions.push(item.question);
        if (item.request) listedRequests.push(item.request);
        if (item.wait) {
          if (settledRuns.has(item.run)) continue;
          // A Run confirmed or withdrawn while this answer was in flight keeps
          // that newer projection; an older answer may not revive its wait.
          if (takeoverChanged(item.run)) continue;
          noteRun(item.run, item.conversation, item.bot);
          if (!isSubagentRun(item.run)) {
            seedRun(setChatState, item.conversation, item.run, "waiting");
            seeded.add(item.conversation);
          }
          setWait(setChatState, item.run, item.wait);
          continue;
        }
        if (settledRuns.has(item.run)) continue;
        noteRun(item.run, item.conversation, item.bot);
        // A Subagent's wait belongs to its background line, not to the Chat's
        // own state: the snapshot's background list already registered it.
        if (isSubagentRun(item.run)) continue;
        seedRun(setChatState, item.conversation, item.run, "waiting");
        seeded.add(item.conversation);
      }
      rememberApprovalSeqs(setChatState, fullCards);
      // The Space's answer is the authority: an Approval it no longer lists is
      // answered, wherever the page last heard about it. A Group keeps the
      // cards this page watched answer; the read only replaces the waiting
      // ones. The listed Questions mark their answerability for the browser's
      // own entry filter, and a Question no longer listed stops counting.
      const listedQuestionIds = new Set(listedQuestions.map((question) => question.question));
      const listedApprovalIds = new Set(
        items.flatMap((item) => (item.approval ? [item.approval.approval] : [])),
      );
      const listedTakeoverRuns = new Set(items.flatMap((item) => (item.wait ? [item.run] : [])));
      // The one answer replaces the whole identity table. An event that landed
      // while the reads ran is replayed over this answer by the record feed,
      // and its handler adds the identity the Space just sent.
      const listedAttention: AttentionIdentities = {
        questions: Object.fromEntries(listedQuestions.map((known) => [known.question, known.chat])),
        approvals: Object.fromEntries(
          items.flatMap((item) =>
            item.approval ? [[item.approval.approval, item.conversation] as const] : [],
          ),
        ),
        requests: Object.fromEntries(
          listedRequests.map((request) => [request.request, request.chat]),
        ),
        takeovers: Object.fromEntries(
          items.flatMap((item) => (item.wait ? [[item.run, item.conversation] as const] : [])),
        ),
      };
      const groupIds = new Set(groups.map((group) => group.id));
      // The Groups the answer names or the page already holds, so a failed
      // Group read cannot empty the Cards and an item can rebuild one whose
      // Card the page never saw.
      const groupKeys = new Set([
        ...groupIds,
        ...Object.keys(chatState.groupApprovals),
        ...groupCards.keys(),
      ]);
      setChatState((draft) => {
        // Only the ids this page held before the read may be retired by it. An
        // id a concurrent path added while the answer was in flight (a Vault
        // refresh or a screen-wait read) survives; a later answer names it.
        for (const kind of ["questions", "approvals", "requests", "takeovers"] as const) {
          for (const id of knownAttention[kind]) {
            if (kind === "takeovers" && takeoverChanged(id)) continue;
            if (!(id in listedAttention[kind])) delete draft.attention[kind][id];
          }
          for (const [id, conversation] of Object.entries(listedAttention[kind])) {
            if (kind === "takeovers" && takeoverChanged(id)) continue;
            draft.attention[kind][id] = conversation;
          }
        }
        // Every pending Approval, not only the ones in the new Group list: a
        // Group the page left while offline is gone from the list, and its old
        // Card must not keep counting.
        for (const id of Object.keys(draft.pending)) {
          if (!listedApprovalIds.has(id)) delete draft.pending[id];
        }
        for (const approval of fullCards) draft.pending[approval.approval] = approval;
        for (const id of groupKeys) {
          const merged = mergeGroupApprovals(
            groupCards.get(id) ?? [],
            draft.groupApprovals[id] ?? [],
          );
          const remaining = merged.filter(
            (card) => !isWaitingApproval(card) || listedApprovalIds.has(card.approval),
          );
          // A Group the Space's new list no longer names, or one with no card
          // left, keeps no projection at all. A failed Group read names no
          // Group, so it leaves every Card where the attention answer put it.
          if (
            (groupsRead &&
              !groupIds.has(id) &&
              !boardCardIds.has(id) &&
              !isBoardConversation(id)) ||
            remaining.length === 0
          ) {
            delete draft.groupApprovals[id];
          } else {
            draft.groupApprovals[id] = remaining;
          }
        }
        for (const [id, question] of Object.entries(draft.questions)) {
          if (listedQuestionIds.has(id)) continue;
          // A Question the record answered, closed, expired, or made
          // unanswerable leaves the page's projection; one that landed while
          // the read was in flight keeps its place.
          if (
            knownQuestions.has(id) &&
            !question.decision &&
            !question.expired &&
            question.closed !== true
          ) {
            delete draft.questions[id];
          }
        }
        draft.questions = mergeQuestions(listedQuestions, draft.questions);
        // The Space's word about a screen wait is the authority: a takeover it
        // no longer lists (answered, withdrawn, or no longer answerable) stops
        // counting.
        for (const [run, wait] of Object.entries(draft.waits)) {
          if (wait.reason !== "takeover" || wait.answer === "not_now") continue;
          if (takeoverChanged(run)) continue;
          if (knownTakeovers.has(run) && !listedTakeoverRuns.has(run)) delete draft.waits[run];
        }
      });
      applyApprovalEvents();
      // Credential requests hydrate the same attention list: the Space names
      // only the acting User's requests, even in a Group, so the map keeps the
      // strict visibility the record gives them.
      const waitingRequests = listedRequests.filter(
        (request) => !isRequestAnswered(request) && !answeredRequests.has(request.request),
      );
      for (const request of waitingRequests) noteVaultRequest(request);
      setChatState((draft) => {
        for (const request of waitingRequests) draft.requests[request.request] = { ...request };
      });
      // The Space's answer is the authority: a request it no longer lists is
      // answered. What landed while the read ran is replayed over it, so an ask
      // the page already showed stays shown.
      pruneCalibrationRequests(
        waitingRequests.map((request) => request.request),
        sentRequestRevisions,
      );
      applyRequestEvents();
      // The Chat on screen takes the Space's word about itself over the copy it
      // holds: the header, the badge and the composer read the same projection,
      // and the page follows the Run the Space names for it — the one that
      // works, not the one that queued behind it. The write is staged while the
      // answer is read back, so the answer itself is what answers.
      const current = activeConversation();
      const answered = current
        ? isGroup(current)
          ? { ...current, ...groups.find((group) => group.id === current.id) }
          : { ...current, ...chats.find((chat) => chat.id === current.id) }
        : null;
      if (answered) {
        // The Space's word is the authority: when it names a Run other than the
        // one the page follows, the page follows the one it names — the Run the
        // User let work while the page was away, not the one it last heard
        // about.
        if (!isGroup(answered)) followNamed(answered.active_run);
        // A Chat the Space says holds no Run and is idle keeps nothing: the page
        // lets go of the follow, the place it held in the queue and the Runs it
        // still holds, so the composer opens again — and a read that is still on
        // its way about a Run the Space no longer names is dropped when it
        // lands, because the version it was sent with is no longer the page's.
        if (
          (!isGroup(answered) ? answered.active_run === null : answered.active_runs.length === 0) &&
          answered.status === "idle"
        ) {
          clearFollowed();
          releaseRuns(setChatState, answered.id);
        }
        if (session !== sessionGeneration) return;
        if (isGroup(answered)) updateChat({ activeGroup: answered });
        else updateChat({ activeChat: answered });
        await refreshActive(answered, runGeneration);
      }
    } catch {
      // A failed read leaves the replayed events as the answer.
    }
  }

  // An older Space has no attention_list. The previous client's two reads are
  // still the best answer it can give: approvals and credential requests stay
  // authoritative, while Questions and takeovers keep their event state.
  async function calibrateLegacy(groups: Group[], session: number): Promise<void> {
    // Each read commits on its own. A failed read leaves that class's old
    // projections and identities alone; only an answer, including an empty
    // one, is authoritative.
    let approvals: GroupApproval[] | null = null;
    try {
      approvals = await commands.command("approval_list", {});
    } catch {
      // The read failed: the events and the last answer remain the page's word.
    }
    if (session !== sessionGeneration) return;
    const fullCards =
      approvals?.filter((card): card is Approval => !isAudienceApproval(card)) ?? [];
    const groupCards = new Map<string, GroupApproval[]>();
    for (const card of approvals ?? []) {
      if (!isAudienceApproval(card)) continue;
      const conversation = approvalConversation(card);
      const cards = groupCards.get(conversation) ?? [];
      cards.push(card);
      groupCards.set(conversation, cards);
    }
    if (approvals !== null) rememberApprovalSeqs(setChatState, fullCards);
    const sentRequestRevisions = new Map(
      Object.keys(chatState.requests).map((id) => [id, vaultRequestRevisions.get(id) ?? 0]),
    );
    const vault = await readVault();
    if (session !== sessionGeneration) return;
    const waitingRequests =
      vault?.requests.filter(
        (request) => !isRequestAnswered(request) && !answeredRequests.has(request.request),
      ) ?? [];
    setChatState((draft) => {
      if (approvals !== null) {
        for (const id of Object.keys(draft.pending)) {
          if (!fullCards.some((card) => card.approval === id)) delete draft.pending[id];
        }
        for (const card of fullCards) draft.pending[card.approval] = card;
        for (const group of groups) {
          draft.groupApprovals[group.id] = mergeGroupApprovals(
            groupCards.get(group.id) ?? [],
            draft.groupApprovals[group.id] ?? [],
          );
        }
        draft.attention.approvals = Object.fromEntries(
          approvals
            .filter((card) => !isAudienceApproval(card) || card.can_answer === true)
            .map((card) => [card.approval, approvalConversation(card)]),
        );
      }
      if (vault !== null) {
        draft.attention.requests = Object.fromEntries(
          waitingRequests.map((request) => [request.request, request.chat]),
        );
      }
    });
    applyApprovalEvents();
    if (vault !== null) {
      adoptVault(vault);
      pruneCalibrationRequests(
        waitingRequests.map((request) => request.request),
        sentRequestRevisions,
      );
      applyRequestEvents();
    }
    if (activeConversation()) await refreshActive(activeConversation()!, runGeneration);
  }

  async function refreshGroups() {
    try {
      const groups = await commands.command("group_list");
      const sorted = [...groups].sort((left, right) => left.id.localeCompare(right.id));
      const current = chatState.activeGroup;
      const refreshed = current ? sorted.find((group) => group.id === current.id) : undefined;
      seedGroups(sorted);
      setGroupActivities((activities) => {
        const next = { ...activities };
        for (const group of sorted) {
          const active = new Set(group.active_runs.map((summary) => summary.run));
          for (const summary of group.active_runs) {
            noteRun(summary.run, group.id, summary.bot);
            if (!next[summary.run]) {
              next[summary.run] = {
                run: summary.run,
                bot: summary.bot,
                step: 0,
                actions: [],
                plan: [],
                files: [],
                error: null,
                usage: acceptedUsage(summary.run),
              };
            }
          }
          for (const run of Object.keys(next)) {
            if (runChats.get(run) === group.id && !active.has(run)) delete next[run];
          }
        }
        return next;
      });
      updateChat({
        groups: sorted,
        ...(current && refreshed ? { activeGroup: refreshed } : {}),
      });
      if (current && !groups.some((group) => group.id === current.id)) backToList();
    } catch {
      // A failed membership read leaves the record events the page already saw.
    }
  }

  async function refreshGroupApprovals(group: string) {
    try {
      const approvals = await commands.command("approval_list", { chat: group });
      setChatState((draft) => {
        draft.groupApprovals[group] = mergeGroupApprovals(
          approvals,
          draft.groupApprovals[group] ?? [],
        );
      });
      applyApprovalEvents();
    } catch {
      // A failed Approval read leaves the Cards the record already sent.
    }
  }

  async function refreshGroupQuestions(group: string) {
    const questions = await readQuestions(group);
    if (questions) adoptQuestions(questions);
  }

  function showGroupApproval(card: GroupApproval) {
    const conversation = approvalConversation(card);
    setChatState((draft) => {
      if (!isAudienceApproval(card) && card.seq) {
        draft.approvalSeqs[card.approval] ??= card.seq;
      }
      const shown = draft.groupApprovals[conversation] ?? [];
      if (!shown.some((known) => known.approval === card.approval)) {
        draft.groupApprovals[conversation] = [...shown, card].sort(byGroupApproval);
      }
      const group = draft.groups.find((known) => known.id === conversation);
      if (group && isWaitingApproval(card)) group.status = "waiting";
      if (draft.activeGroup?.id === conversation && isWaitingApproval(card)) {
        draft.activeGroup.status = "waiting";
      }
    });
  }

  function answerGroupApproval(approval: string, allow: boolean) {
    setChatState((draft) => {
      for (const [conversation, cards] of Object.entries(draft.groupApprovals)) {
        draft.groupApprovals[conversation] = cards.map((card) =>
          card.approval === approval ? { ...card, decided: allow } : card,
        );
      }
    });
  }

  function expireGroupApproval(approval: string, conversation: string) {
    setChatState((draft) => {
      const cards = draft.groupApprovals[conversation] ?? [];
      if (!isGroupConversation(conversation)) {
        const remaining = cards.filter((card) => card.approval !== approval);
        if (remaining.length === 0) delete draft.groupApprovals[conversation];
        else draft.groupApprovals[conversation] = remaining;
        return;
      }
      for (const card of cards) {
        if (card.approval === approval) card.expired = true;
      }
      if (cards.some((card) => isWaitingApproval(card) && card.expired !== true)) return;
      const settle = (group: Group) => {
        if (group.status === "waiting") {
          group.status = group.active_runs.length > 0 ? "working" : "idle";
        }
      };
      const group = draft.groups.find((known) => known.id === conversation);
      if (group) settle(group);
      if (draft.activeGroup?.id === conversation) settle(draft.activeGroup);
    });
  }

  const groupEvents: GroupEventHost = {
    read: () => ({ groups: chatState.groups, activeGroup: chatState.activeGroup }),
    write: (groups, activeGroup) => updateChat({ groups, ...(activeGroup ? { activeGroup } : {}) }),
    refreshGroups: () => void refreshGroups(),
    forgetGroup,
    backToList,
    accountId: () => account()?.id ?? null,
    taskChanged: () => setTaskEvents((count) => count + 1),
    boardChanged: () => setBoardEvents((count) => count + 1),
  };

  // The desktop shell has no Web Push. Its page reports the events the Space
  // would notify for, once the User has muted no scope and is not watching the
  // window; the shell draws the native notification. The payload names the Bot
  // and what happened, never work content.
  const notified = new Set<string>();
  const NOTIFIED_LIMIT = 128;
  function rememberNotice(key: string): void {
    notified.add(key);
    if (notified.size <= NOTIFIED_LIMIT) return;
    const oldest = notified.values().next().value;
    if (oldest !== undefined) notified.delete(oldest);
  }
  function notifyDesktop(event: RecordEvent): void {
    if (!nativeNotificationsAvailable() || windowIsWatched()) return;
    const accountId = account()?.id ?? null;
    if (accountId === null) return;
    const muted = (chat: string | null, bot: string | null): boolean => {
      if (notifications.muted({ kind: "space" })) return true;
      // Chat, Group, and Board ids are globally unique, so a mute saved for
      // this conversation can be consulted without every list loaded.
      if (
        chat !== null &&
        (notifications.muted({ kind: "group", group: chat }) ||
          notifications.muted({ kind: "board", board: chat }))
      ) {
        return true;
      }
      return bot !== null && notifications.muted({ kind: "bot", bot });
    };
    const botName = (bot: string): string =>
      chatState.bots.find((known) => known.id === bot)?.name ?? t("group.member");
    if (event.kind === "neha.run.finished") {
      const data = event.data;
      if (retiredField(data, "quiet", isBoolean) === true || event.acting !== accountId) return;
      const owner = runChats.get(data.run);
      if (owner === undefined) return;
      // The Run names the Bot that worked, wherever its Chat is: the reply of
      // a background Chat is not in this page's Messages.
      const bot = runBots.get(data.run) ?? null;
      // The finished event names no Chat; the page remembered it from the
      // queue event, so every mute scope the User saved still applies.
      if (muted(owner, bot)) return;
      const name = bot === null ? t("group.member") : botName(bot);
      const failed = data.status === "failed";
      const key = `run:${data.run}`;
      if (notified.has(key)) return;
      // A failed Run may have no reply Message, so its finish event alone names
      // the failure; an answer only opens a Message a successful Run wrote.
      let message: string | null = null;
      if (!failed) {
        const reply = data.reply;
        if (reply === null) return;
        message = reply;
      }
      rememberNotice(key);
      showNativeNotification({
        title: name,
        body: t(failed ? "notify.native.failed" : "notify.native.finished", { name }),
        chat: owner,
        message,
      });
      return;
    }
    let waiting: string | null;
    let chat: string | null;
    let acting: string | null;
    let bot: string | null;
    if (event.kind === "neha.approval.requested") {
      // Only the full ask names the Chat and the Acting User; the Group
      // projection leaves the notification to the Acting User's own page.
      if (!("chat" in event.data)) return;
      waiting = event.data.approval;
      chat = event.data.chat;
      acting = event.data.acting;
      bot = event.data.bot;
    } else if (event.kind === "neha.question.requested") {
      const data = event.data;
      waiting = data.question;
      chat = data.chat;
      acting = data.acting;
      bot = data.bot;
    } else if (event.kind === "neha.vault.requested") {
      const data = event.data;
      waiting = data.request;
      chat = data.chat;
      acting = data.acting;
      bot = data.bot;
    } else {
      return;
    }
    if (chat === null || acting !== accountId) return;
    if (muted(chat, bot)) return;
    const key = `wait:${waiting}`;
    if (notified.has(key)) return;
    rememberNotice(key);
    const name = bot === null ? t("group.member") : botName(bot);
    showNativeNotification({
      title: name,
      body: t("notify.native.waiting", { name }),
      chat,
      message: null,
    });
  }

  function handleRecordEvent(event: RecordEvent) {
    if (notifications.applyEvent(event)) return;
    notifyDesktop(event);
    // Another client changed this User's sending preference: the composer
    // reads the change without waiting for a Settings visit.
    if (event.kind === "neha.user.in_flight_mode") {
      const user = typeof event.data.user === "string" ? event.data.user : null;
      const mode = event.data.in_flight_mode;
      if (user === account()?.id && (mode === "steer" || mode === "queue")) {
        updateSettings({ inFlightMode: mode });
      }
      return;
    }
    // Another client changed how often this User's Bots ask.
    if (event.kind === "neha.user.approval_mode") {
      const user = typeof event.data.user === "string" ? event.data.user : null;
      const mode = event.data.approval_mode;
      if (user === account()?.id && (mode === "standard" || mode === "never_ask")) {
        updateSettings({ approvalMode: mode });
      }
      return;
    }
    // A key an older record wrote on a kind whose current payload no longer
    // names it; the guard keeps every read typed.
    function retiredField<T>(key: string, guard: (value: unknown) => value is T): T | null {
      const value = (event.data as Record<string, unknown>)[key];
      return guard(value) ? value : null;
    }
    const isBoolean = (value: unknown): value is boolean => typeof value === "boolean";
    const isNumber = (value: unknown): value is number => typeof value === "number";
    const isString = (value: unknown): value is string => typeof value === "string";

    const chat =
      "chat" in event.data && typeof event.data.chat === "string" ? event.data.chat : null;
    // A Board's Messages and Files are read by the Board's own Thread and
    // Library, never by a private Chat projection. One Board event re-reads
    // the lists, the open Board, and the Thread it shows.
    if (
      (event.kind === "neha.message.added" ||
        event.kind === "neha.file.added" ||
        event.kind === "neha.file.deleted") &&
      chat !== null &&
      isBoardConversation(chat)
    ) {
      // The Board's own surfaces re-read what the Message or File changed; the
      // Board lists themselves did not change. Bot Library also lists Board
      // Files authored by a Bot, so bump `fileEvents` on File changes too.
      setBoardContentEvents((count) => count + 1);
      if (event.kind === "neha.file.added" || event.kind === "neha.file.deleted") {
        setFileEvents((count) => count + 1);
      }
      return;
    }
    if (applyGroupBoardEvent(groupEvents, event)) {
      // A membership or grant change can take away (or grant) the right to
      // answer what the Group holds: one debounced read of the authoritative
      // list reconciles every attention projection.
      if (
        event.kind === "neha.group.grant_set" ||
        event.kind === "neha.group.grant_revoked" ||
        event.kind === "neha.group.member_added" ||
        event.kind === "neha.group.member_removed" ||
        event.kind === "neha.group.deleted" ||
        event.kind === "neha.board.grant_set" ||
        event.kind === "neha.board.grant_revoked" ||
        event.kind === "neha.board.archived" ||
        event.kind === "neha.board.deleted"
      ) {
        queueAttentionRefresh();
      }
      return;
    }
    if (event.kind === "neha.group.state_changed") {
      if (typeof event.data.group === "string") {
        void refreshGroups();
        void refreshGroupApprovals(event.data.group);
        void refreshGroupQuestions(event.data.group);
      }
      return;
    }
    if (
      event.kind === "neha.run.queued" ||
      event.kind === "neha.run.started" ||
      event.kind === "neha.run.finished" ||
      event.kind === "neha.run.waiting" ||
      event.kind === "neha.run.resumed"
    ) {
      const run = typeof event.data.run === "string" ? event.data.run : null;
      const owner = chat ?? (run ? runChats.get(run) : null);
      // An end names no Subagent, and the caller is about to take its background
      // line away: a Run the page knows only from that line is recognized here,
      // before the line goes, so its end cannot settle the Chat's own state.
      if (event.kind === "neha.run.finished" && run && isBackgroundRun(run)) {
        subagentRuns.add(run);
      }
      applyBackground(event, event.data, owner ?? null, run);
      if (owner && isGroupConversation(owner)) void refreshGroups();
    }
    if (
      event.kind === "neha.bot.created" ||
      event.kind === "neha.chat.created" ||
      event.kind === "neha.computer.created" ||
      event.kind === "neha.provider.added" ||
      event.kind === "neha.provider.removed"
    ) {
      // The first Bot arrives after setup connects a Provider. A wide window
      // opens the default Chat once that event brings the first conversation;
      // a phone keeps its roster until the User chooses one. A burst starts one
      // read and queues one reread, so the last event still asks for the open.
      const firstOpen =
        !isMobile() && chatState.chats.length === 0 && chatState.groups.length === 0;
      void record().loadWorkspace(firstOpen);
      // A Computer another client paired or created is one the Settings
      // surface lists.
      if (event.kind === "neha.computer.created") {
        setComputerEvents((count) => count + 1);
        void refreshComputers();
      }
      return;
    }
    if (event.kind === "neha.user.primary_bot_set") {
      if (event.data.user !== account()?.id) return;
      void refreshBots();
      const opened = pageBotId();
      if (opened) void botPage.reloadPageBot(opened);
      return;
    }
    // A User joined, a role moved, or an Admin changed the Space's settings or
    // Desktop quotas: the People section reads the Users and the First Bot
    // setting again, the Computers section reads the quotas, and the signed-in
    // account takes its own role from the same answer.
    if (
      event.kind === "neha.user.joined" ||
      event.kind === "neha.user.removed" ||
      event.kind === "neha.user.updated" ||
      event.kind === "neha.user.transferred" ||
      event.kind === "neha.space.updated" ||
      event.kind === "neha.space.quotas_updated"
    ) {
      if (
        event.kind === "neha.space.updated" &&
        typeof event.data.standing_work_paused === "boolean"
      ) {
        standingWork.applySpacePaused(event.data.standing_work_paused);
      }
      setPeopleEvents((count) => count + 1);
      return;
    }
    // Another Admin created or revoked a pending invitation: the People section
    // reads the list again, so a used or revoked link leaves the screen.
    if (event.kind === "neha.invitation.changed") {
      setPeopleEvents((count) => count + 1);
      return;
    }
    // A policy another client changed reaches the Settings pane without a
    // reload; it applies to every Bot of the owner, so no Bot view changes.
    if (event.kind === "neha.computer.execution_policy") {
      setComputerEvents((count) => count + 1);
      void refreshComputers();
      return;
    }
    // Another client changed a Computer's sharing or name, or deleted it: the
    // Settings list and an open Bot's page both show it.
    if (
      event.kind === "neha.computer.updated" ||
      event.kind === "neha.computer.renamed" ||
      event.kind === "neha.computer.deleted" ||
      event.kind === "neha.computer.grant.added" ||
      event.kind === "neha.computer.grant.removed"
    ) {
      setComputerEvents((count) => count + 1);
      void refreshComputers();
      // A Grant also changes the Bot's own view, and the Chat's selector reads
      // it from there.
      void refreshBots();
      const opened = pageBotId();
      if (opened) void botPage.reloadPageBot(opened);
      return;
    }
    // A Bot's page reads its own Bot, its Computers, and its rules again, so a
    // change another client made shows without a reload.
    if (
      event.kind === "neha.bot.updated" ||
      event.kind === "neha.bot.moved" ||
      event.kind === "neha.bot.renamed" ||
      event.kind === "neha.bot.access.changed"
    ) {
      // A move changes both Computers' home_bots and can consume a grant.
      // Settings may be open without an active Bot page to refresh that list.
      if (event.kind === "neha.bot.moved") void refreshComputers();
      void refreshBots().then(() => {
        const opened = pageBotId();
        if (opened) void botPage.reloadPageBot(opened);
      });
      // A rename renames the Chat on screen too: its header names the Bot, so
      // it shows the new name without waiting for a read. A picture updates
      // the header, empty state, open details, and roster the same way.
      // A Bot's sharing change can take away (or grant) the right to answer
      // what waits for it, even while a Run keeps working.
      if (event.kind === "neha.bot.access.changed") queueAttentionRefresh();
      const name = retiredField("name", isString);
      const bot = retiredField("bot", isString);
      const patch: Partial<Bot> = {};
      if (name !== null) patch.name = name;
      if (event.kind === "neha.bot.updated" && event.data.picture !== undefined) {
        patch.picture = event.data.picture;
      }
      if (bot !== null && Object.keys(patch).length > 0) {
        updateChat({
          bots: chatState.bots.map((known) => (known.id === bot ? { ...known, ...patch } : known)),
          ...(chatState.activeBot?.id === bot
            ? { activeBot: { ...chatState.activeBot, ...patch } }
            : {}),
          ...(chatState.pageBot?.id === bot ? { pageBot: { ...chatState.pageBot, ...patch } } : {}),
        });
      }
      return;
    }
    if (event.kind === "neha.bot.deleted") {
      // A deleted Bot takes every wait it asked for with it; the authoritative
      // list retires what the page still derives.
      queueAttentionRefresh();
      const bot = typeof event.data.bot === "string" ? event.data.bot : null;
      if (bot) void applyBotDeleted(bot);
      return;
    }
    // Skill contents, server connection state, and Bot bindings all appear in
    // Info. The page read owns the authorized names; the roster read keeps its
    // enabled-component counts current beside it.
    if (
      event.kind.startsWith("neha.skill.") ||
      event.kind.startsWith("neha.mcp.") ||
      event.kind.startsWith("neha.bot.skill.") ||
      event.kind.startsWith("neha.bot.mcp.")
    ) {
      setLibraryEvents((count) => count + 1);
      void refreshBots();
      const opened = pageBotId();
      if (opened) void botPage.reloadPageBot(opened);
      return;
    }
    if (event.kind === "neha.rule.added" || event.kind === "neha.rule.removed") {
      void botPage.refreshRules();
      return;
    }
    if (event.kind === "neha.memory.added" || event.kind === "neha.memory.removed") {
      // A memory event names its Bot only when it adds an entry; a removal
      // belongs to the Bot whose page is open, so any open page reads again. A
      // page that is still opening reads once more after its first answer,
      // because that answer may predate the event.
      const changed = retiredField("bot", isString);
      botPage.memoryChanged(changed);
      return;
    }
    if (standingWork.applyEvent(event)) return;
    if (event.kind === "neha.provider.models_updated" || event.kind === "neha.provider.updated") {
      setProviderEvents((count) => count + 1);
      return;
    }
    // A Page change: every Page Card, and the viewer when one is open, reads
    // its Page again. The Card and the viewer keep a generation guard, so an
    // answer about an older Page never overwrites a newer one, and a Page the
    // reader may no longer read closes instead of showing the last answer.
    if (isPageEvent(event.kind)) {
      setPageEvents((count) => count + 1);
      return;
    }
    if (event.kind.startsWith("neha.vault.")) setVaultEvents((count) => count + 1);
    // A File changed. The event still refreshes the open Chat below; the count
    // is what tells a Bot's Library that its Files changed.
    if (event.kind === "neha.file.added" || event.kind === "neha.file.deleted") {
      setFileEvents((count) => count + 1);
    }
    // An event that changed what a library holds or who may use it: the views
    // read the lists it touched again. Every other event leaves them alone.
    if (isLibraryEvent(event.kind)) setLibraryEvents((count) => count + 1);
    const run = retiredField("run", isString);
    if (event.kind === "neha.message.added" && chat) {
      if (retiredField("quiet", isBoolean) === true || (run !== null && quietRuns.has(run))) return;
      const text = typeof event.data.text === "string" ? event.data.text : "";
      const carried = typeof event.data.file === "string" ? event.data.file : null;
      // A tool's Card arrives with the Message that carries it; keep it for the
      // read that follows, which may answer with the record as it was before.
      const card = readCard(event.data.card);
      // A silent RunFinished has no Message. If an older record still names an
      // empty reply, it must not create an empty row or an unread mark.
      if (text === "" && carried === null && card === null) return;
      const id = typeof event.data.message === "string" ? event.data.message : null;
      if (card?.kind === "question" && card.question && id && event.author.kind === "bot" && run) {
        const input = card.input as { text?: unknown; options?: unknown; detail?: unknown } | null;
        if (input && typeof input.text === "string") {
          showQuestion(setChatState, {
            question: card.question,
            answer: null,
            message: id,
            run,
            chat,
            bot: event.author.id,
            acting: event.acting ?? "",
            step: retiredField("step", isNumber) ?? 0,
            index: retiredField("index", isNumber) ?? 0,
            call: retiredField("call", isString) ?? "",
            input: {
              text: input.text,
              ...(Array.isArray(input.options)
                ? {
                    options: input.options.filter(
                      (option): option is string => typeof option === "string",
                    ),
                  }
                : {}),
              ...(typeof input.detail === "string" ? { detail: input.detail } : {}),
            },
            decision: null,
            expired: false,
            expires_at: null,
            closed: false,
            // The Message precedes the Question request. Its placeholder must
            // not outrank the request's recorded outcome in a later read.
            seq: "",
          });
        }
      }
      const runs = Array.isArray(event.data.runs)
        ? event.data.runs.filter((value): value is string => typeof value === "string")
        : run
          ? [run]
          : [];
      // Only the open Chat may keep a live copy: the page reads no other Chat,
      // so no read of it is on its way that could answer without this Message,
      // and a copy no read retires would hold memory forever. A Message or Card
      // the view already holds needs no copy either.
      const shown = chat === activeId();
      const known = shown ? chatState.messages.find((message) => message.id === id) : undefined;
      const handoff = readHandoff(event.data.handoff);
      const automation = readAutomation(event.data.automation);
      const replyTo = typeof event.data.reply_to === "string" ? event.data.reply_to : null;
      const replied = replyTo ? chatState.messages.find((message) => message.id === replyTo) : null;
      const runMessage = run
        ? chatState.messages.find(
            (message) => message.run === run || (message.runs ?? []).includes(run),
          )
        : undefined;
      const runThread = run
        ? (runThreads.get(run) ?? runMessage?.thread_id ?? runMessage?.id)
        : undefined;
      const threadId =
        retiredField("thread_id", isString) ??
        retiredField("thread", isString) ??
        replied?.thread_id ??
        replied?.id ??
        runThread;
      if (shown && card && id && !known?.card) keepLiveCard(id, chat, card);
      // The read that follows may predate the record's write of this Message,
      // so the live event keeps the whole Message, not only its Card.
      if (shown && id && !known) {
        keepLiveMessage({
          id,
          chat,
          author: event.author,
          acting: event.acting ?? null,
          text,
          at: event.at,
          seq: event.seq,
          run,
          runs,
          mentions: Array.isArray(event.data.mentions)
            ? event.data.mentions.filter((value): value is string => typeof value === "string")
            : [],
          all_bots: event.data.all_bots === true,
          reply_to: replyTo,
          ...(threadId ? { thread_id: threadId } : {}),
          ...(handoff ? { handoff } : {}),
          ...(automation ? { automation } : {}),
          file: carried,
          ...(card ? { card } : {}),
        });
      }
      // A Card-only Message has no text, so the preview names the app instead.
      // The event's own time keeps the row's clock current without a read.
      setPreview(setChatState, chat, {
        text,
        file: carried !== null,
        card: card !== null,
        at: event.at,
      });
      // A Bot reply names its Run, which is how the page learns which Chat a
      // Run belongs to: the events that end a Run name no Chat.
      if (run) noteRun(run, chat);
      // A reply that carries a File names the Run that made it, so the File
      // belongs to that Run's work: only a Bot reply does. A File the User
      // uploaded is theirs, and a File another Run of the same Bot made is
      // that Run's.
      if (
        event.author.kind === "bot" &&
        carried &&
        run &&
        readsConversation(chat) &&
        keepsRun(run)
      ) {
        noteFile(run, carried);
      }
      const knownGroup = chatState.groups.some((group) => group.id === chat);
      const knownChat = chatState.chats.some((known) => known.id === chat);
      const ownMessage = event.author.kind === "user" && event.author.id === account()?.id;
      if (!ownMessage && !readsConversation(chat)) {
        if (knownGroup) markUnread(setChatState, chat);
        // A private Chat only marks a Bot Message. A Conversation this page
        // has not read could be either kind, so a User Message waits for the
        // calibration Group list instead of being assumed private.
        else if (event.author.kind === "bot") markUnread(setChatState, chat);
        else if (!knownChat) rememberPendingUnknownUnread(chat);
      }
    }
    if (event.kind === "neha.chat.compacted") {
      // A compaction moves the boundary Message the Chat marks, and only a read
      // of the record answers with the new mark; the summary the event carries
      // is the Model's, never the stream's. The open Chat reads its record
      // again, and a read that lands after the reader moved on is dropped.
      if (chat && chatState.activeChat?.id === chat) queueRefresh();
      return;
    }
    if (event.kind === "neha.run.queued") {
      if (event.data.quiet === true) {
        if (run) quietRuns.add(run);
        return;
      }
      if (run && chat) {
        const bot = typeof event.data.bot === "string" ? event.data.bot : null;
        noteRun(run, chat, bot, event.data.subagent_title);
        // A Subagent's turn is its parent's work in the background: it is
        // recorded here so every later event about the Run is recognized, but
        // it holds no place in the Chat's own projection.
        if (typeof event.data.subagent === "string" || event.data.origin === "subagent") {
          noteSubagentRun(run, chat, event.data.subagent_title, bot);
        }
        holdChatRun(chat, run, "queued");
        // The command result may hold an older place than the record does.
        if (activeId() === chat && isFollowing(run)) void refreshRunPlace(run);
      }
      return;
    }
    if (event.kind === "neha.run.started") {
      if (retiredField("quiet", isBoolean) === true || (run !== null && quietRuns.has(run))) return;
      if (!run || !chat) return;
      const bot = typeof event.data.bot === "string" ? event.data.bot : null;
      const subagentTitle = retiredField("subagent_title", isString);
      noteRun(run, chat, bot, subagentTitle);
      if (typeof event.data.subagent === "string") noteSubagentRun(run, chat, subagentTitle, bot);
      // A started Subagent Run updates its background line (the caller already
      // did) and nothing else: no wait, no Activity card, no follow.
      if (isSubagentRun(run)) return;
      setWait(setChatState, run, null);
      holdChatRun(chat, run, "running");
      if (activeId() !== chat) return;
      // A Run of the Chat on screen keeps a card from the moment it starts: the
      // page may follow a newer queued Run, and the Run that works ahead of it
      // is the work the stream shows.
      if (!chatState.activeGroup) {
        updateGroupActivity(run, (current) => current ?? initialActivity(run));
      }
      if (isFollowing(run)) {
        advanceRun(run, "running");
      } else if (followed) {
        // Another Run of this Bot left the queue; read the place we hold now.
        if (followed.step === "queued") void refreshRunPlace(followed.run);
      } else {
        // Another client started this Run; follow it from the record.
        followRun(run, "running");
      }
      return;
    }
    // A word about a Run's work means it is not waiting: a wait that raced a
    // released screen was settled by the Space without another event.
    if (
      run &&
      (event.kind === "neha.run.step" ||
        event.kind === "neha.run.reply" ||
        event.kind === "neha.run.planned" ||
        event.kind === "neha.action.started")
    ) {
      settleRacedWait(run);
    }
    if (event.kind === "neha.run.step" && run && keepsRun(run)) {
      noteStep(run, stepOf(event.data));
      if (event.data.usage != null) queueRunUsage(run);
    }
    if (event.kind === "neha.run.reply" && run && keepsRun(run)) {
      if (event.data.usage != null) queueRunUsage(run);
    }
    if (event.kind === "neha.run.planned") {
      // The event names no Chat: the page keys the plan by Run, and a Chat's row
      // reads it from the Run that Chat works on.
      if (!run) return;
      if (isSubagentRun(run)) return;
      if (quietRuns.has(run)) return;
      const entries = planEntriesOf(event.data);
      if (!entries) return;
      notePlan(run, entries);
      return;
    }
    if (event.kind === "neha.action.started" && run && keepsRun(run)) {
      const target = typeof event.data.computer === "string" ? event.data.computer : null;
      startAction(
        run,
        stepOf(event.data),
        actionOf(event.data),
        toolOf(event.data),
        serverOf(event.data),
        target,
      );
      // Remember which actions ran on an SSH Computer: a granted one may be
      // shown while the Chat's Home is Local or Hosted.
      const mine = chatState.computers.find((known) => known.id === target);
      if (mine?.kind === "ssh") sshActions.add(actionOf(event.data));
    }
    if (event.kind === "neha.action.finished" && run) {
      const error = typeof event.data.error === "string" ? event.data.error : null;
      const image = typeof event.data.image === "string" ? event.data.image : null;
      const status = actionStatusOf(event.data.status);
      // A Run a stop settled is no longer active, so its interrupted action's
      // end belongs to the stopped row that already holds the tool.
      if (keepsRun(run)) {
        finishAction(run, stepOf(event.data), actionOf(event.data), status, error, image);
      } else {
        finishStoppedAction(run, stepOf(event.data), actionOf(event.data), status, error, image);
      }
      // An SSH Computer's connection state changes in the pool, not on the
      // link channel this page follows, so the panel could keep saying Ready
      // after a connection succeeded or failed. A Chat that shows one reads the
      // list again when its action settles.
      const finished = actionOf(event.data);
      const ranOnSsh = sshActions.delete(finished);
      if (ranOnSsh || showsSshComputer()) void refreshOpenComputers();
    }
    if (event.kind === "neha.run.finished") {
      // RunFinished carries no Chat, so the page looks up the Chat it remembered
      // for the Run. Only the followed Run may settle the Chat on screen.
      if (!run) return;
      // A Subagent's end retires its background line and nothing else. The
      // caller already removed the line; the title and ownership it kept must
      // not outlive the Run, and no Chat state may settle from a child's end.
      if (isSubagentRun(run)) {
        settledRuns.add(run);
        // A Subagent's end takes the waits it asked for with it: its Card and
        // its identity leave before the background line does.
        forgetRunAttention(setChatState, run);
        reconcileGroupAudience(run);
        forgetSubagentRun(run);
        forgetPlan(run);
        return;
      }
      reconcileGroupAudience(run);
      // A Standing Work history row keeps its Run's later result. Refresh any
      // loaded history that contains this Run, including a quiet Watcher check.
      for (const [work, history] of Object.entries(chatState.standing.history)) {
        if (
          history.some(
            (entry) =>
              (entry.outcome.kind === "started" || entry.outcome.kind === "checked") &&
              entry.outcome.run === run,
          )
        ) {
          void standingWork.loadHistory(work, true);
        }
      }
      if (retiredField("quiet", isBoolean) === true || quietRuns.has(run)) {
        quietRuns.delete(run);
        forgetPlan(run);
        return;
      }
      const outcome = outcomeFrom(event.data);
      // Newer records carry the Usage sequence on the finished event. Older
      // records do not, and the finish event itself is the authoritative write.
      const usageSeq = retiredField("usage_seq", isString) ?? event.seq;
      const adopted = usageLedger.adopt(run, usageSeq, usageFrom(event.data.usage));
      const usage = adopted.usage;
      if (isFollowing(run)) {
        finishFollowing(run, outcome, usage);
        queueRefresh();
        return;
      }
      // A stop's answer may settle a predecessor before the record's end event
      // arrives; that event must not rebuild the stopped row from the followed
      // sibling's card. A Run the page already settled keeps its row.
      if (!settledRuns.has(run)) {
        settledRuns.add(run);
        settleChat(runChats.get(run), run, outcome, usage);
        // The Run's plan belongs to it and does not outlive it.
        forgetPlan(run);
      }
      // A Run of this Bot ahead of ours may have ended and left a better place.
      if (followed?.step === "queued") void refreshRunPlace(followed.run);
      else if (
        run ===
        newestRequestRun(
          chatState.messages,
          () => account()?.id,
          () => chatState.activeGroup !== null,
        )
      )
        queueRefresh();
      return;
    }
    if (event.kind === "neha.question.requested") {
      const question = questionRequested(event);
      if (!question) return;
      if (isBoardConversation(question.chat)) {
        setBoardContentEvents((count) => count + 1);
      }
      // A Group Question's request reaches every reader, but only the acting
      // User owns the Run it waits on. Another member shows the Card and asks
      // the Space whether they may answer; it never follows someone else's
      // Run or derives a Group role rule.
      if (question.acting !== account()?.id) {
        showQuestion(setChatState, question);
        queueAttentionRefresh();
        return;
      }
      // The acting User's own request is answerable now. Only a Group or Board
      // needs the authoritative read to confirm it for the other readers; a
      // private Chat request would spend three reads to confirm what the event said.
      rememberAnswerable("questions", question.question, question.chat);
      if (isGroupConversation(question.chat) || isBoardConversation(question.chat)) {
        queueAttentionRefresh();
      }
      if (!isSubagentRun(question.run) && isBackgroundRun(question.run)) {
        subagentRuns.add(question.run);
      }
      noteRun(question.run, question.chat, question.bot);
      setBackgroundStatus(question.run, "waiting");
      holdChatRun(question.chat, question.run, "waiting");
      showQuestion(setChatState, question);
      applyQuestionEvents();
      if (isSubagentRun(question.run)) return;
      if (activeId() !== question.chat) return;
      if (isFollowing(question.run)) advanceRun(question.run, "waiting");
      else if (!followed) followRun(question.run, "waiting");
      return;
    }
    if (event.kind === "neha.question.decided") {
      const id = typeof event.data.question === "string" ? event.data.question : null;
      const decision = questionDecision(event.data.decision);
      if (!id || !decision || !run) return;
      const target = chat ?? runChats.get(run) ?? chatState.questions[id]?.chat ?? null;
      if (target !== null && isBoardConversation(target)) {
        setBoardContentEvents((count) => count + 1);
      }
      forgetAnswerable("questions", id);
      questionEvents.set(id, { seq: event.seq, decision });
      recordQuestion(setChatState, id, decision, event.seq);
      applyQuestionEvents();
      setBackgroundStatus(run, "running");
      if (isSubagentRun(run)) return;
      if (isFollowing(run)) resumeRun(run);
      return;
    }
    if (event.kind === "neha.question.expired") {
      const id = typeof event.data.question === "string" ? event.data.question : null;
      if (!id || !run) return;
      const target = chat ?? runChats.get(run) ?? chatState.questions[id]?.chat ?? null;
      if (target !== null && isBoardConversation(target)) {
        setBoardContentEvents((count) => count + 1);
      }
      forgetAnswerable("questions", id);
      questionEvents.set(id, { seq: event.seq, expired: true });
      expireQuestion(setChatState, id, event.seq);
      applyQuestionEvents();
      if (isSubagentRun(run)) setBackgroundStatus(run, "running");
      if (isFollowing(run)) resumeRun(run);
      return;
    }
    if (event.kind === "neha.approval.expired") {
      const id = typeof event.data.approval === "string" ? event.data.approval : null;
      const conversation =
        "conversation" in event.data && typeof event.data.conversation === "string"
          ? event.data.conversation
          : null;
      if (!id) return;
      forgetAnswerable("approvals", id);
      approvalEvents.set(id, { seq: event.seq, expired: true });
      expireApproval(setChatState, id, event.seq);
      applyApprovalEvents();
      forgetAttention(setChatState, id);
      // An expired approval no longer holds its Run: the record resumes the Run
      // with the action skipped, so a Subagent's line follows it back to work.
      if (run) setBackgroundStatus(run, "running");
      const targetChat =
        conversation ??
        (chat && (isGroupConversation(chat) || isBoardConversation(chat))
          ? chat
          : run
            ? runChats.get(run)
            : undefined);
      const group = targetChat && isGroupConversation(targetChat) ? targetChat : null;
      const board = targetChat && isBoardConversation(targetChat) ? targetChat : null;
      if (group) {
        expireGroupApproval(id, group);
        void refreshGroups();
        if (activeId() === group) queueRefresh();
      } else if (board) {
        expireGroupApproval(id, board);
        setBoardContentEvents((count) => count + 1);
      } else {
        for (const [bucket, cards] of Object.entries(chatState.groupApprovals)) {
          if (cards.some((card) => card.approval === id)) {
            expireGroupApproval(id, bucket);
            if (!isGroupConversation(bucket)) setBoardContentEvents((count) => count + 1);
          }
        }
      }
      return;
    }
    if (event.kind === "neha.credential.expired") {
      const id = typeof event.data.request === "string" ? event.data.request : null;
      if (!id) return;
      const target =
        chat ?? chatState.requests[id]?.chat ?? (run ? runChats.get(run) : undefined) ?? null;
      if (target !== null && isBoardConversation(target)) {
        setBoardContentEvents((count) => count + 1);
      }
      forgetAnswerable("requests", id);
      requestEvents.set(id, { seq: event.seq, expired: true });
      expireRequest(setChatState, id, event.seq);
      applyRequestEvents();
      setChatState((draft) => {
        delete draft.requests[id];
      });
      return;
    }
    if (event.kind === "neha.approval.requested") {
      const audience = approvalAudience(event);
      if (audience) {
        showGroupApproval(audience);
        if (audience.can_answer === true) {
          rememberAnswerable("approvals", audience.approval, audience.conversation);
        }
        if (isBoardConversation(audience.conversation)) {
          setBoardContentEvents((count) => count + 1);
        } else {
          // The Group's Waiting projection is the Space's, not this page's: read
          // it again so the roster, the header, and the Thread summaries follow
          // the audience Card without the acting User's private read.
          void refreshGroups();
          if (activeId() === audience.conversation) queueRefresh();
        }
        return;
      }
      const approval = approvalRequested(event);
      if (!approval) return;
      if (isBoardConversation(approval.chat)) {
        setBoardContentEvents((count) => count + 1);
      }
      if (!isSubagentRun(approval.run) && isBackgroundRun(approval.run)) {
        subagentRuns.add(approval.run);
      }
      const title = runTitles.get(approval.run);
      if (title) approval.subagent_title = title;
      noteRun(approval.run, approval.chat, approval.bot);
      setBackgroundStatus(approval.run, "waiting");
      // A quiet Watcher check still shows an Approval the User must answer, but
      // it does not put the Chat into Working or Waiting state.
      if (!quietRuns.has(approval.run) && !isSubagentRun(approval.run)) {
        holdChatRun(approval.chat, approval.run, "waiting");
      }
      // Every approval that waits is its own entry, wherever it runs.
      rememberAttention(setChatState, approval);
      rememberAnswerable("approvals", approval.approval, approval.chat);
      if (isGroupConversation(approval.chat)) {
        showGroupApproval(approval);
        // Refresh the Group's approval list so the Space attaches the Thread
        // anchor (`approval.thread`) to the Acting User's complete Card.
        if (activeId() === approval.chat) queueRefresh();
      }
      applyApprovalEvents();
      if (activeId() !== approval.chat) return;
      if (!isGroupConversation(approval.chat)) showApproval(setChatState, approval);
      applyApprovalEvents();
      // The Run stops here until the User answers, and no longer holds a place.
      if (!quietRuns.has(approval.run) && !isSubagentRun(approval.run)) {
        if (isFollowing(approval.run)) advanceRun(approval.run, "waiting");
        else if (!followed) followRun(approval.run, "waiting");
        else if (followed.step === "queued") void refreshRunPlace(followed.run);
      }
    }
    if (event.kind === "neha.approval.decided") {
      const approval = typeof event.data.approval === "string" ? event.data.approval : null;
      forgetAnswerable("approvals", approval);
      const audience = "conversation" in event.data ? event.data : null;
      const conversation =
        audience && typeof audience.conversation === "string" ? audience.conversation : null;
      if (approval && audience && typeof audience.decided === "boolean") {
        approvalEvents.set(approval, { seq: event.seq, decided: audience.decided });
        applyApprovalEvents();
      }
      if (approval && conversation && typeof audience?.decided === "boolean") {
        answerGroupApproval(approval, audience.decided);
        if (isBoardConversation(conversation)) {
          setBoardContentEvents((count) => count + 1);
        } else {
          void refreshGroups();
          if (activeId() === conversation) queueRefresh();
        }
        return;
      }
      const decidedTarget =
        chat ??
        (run ? runChats.get(run) : undefined) ??
        (approval ? chatState.pending[approval]?.chat : undefined) ??
        null;
      if (decidedTarget !== null && isBoardConversation(decidedTarget)) {
        setBoardContentEvents((count) => count + 1);
      }
      const allow = "allow" in event.data ? event.data.allow : null;
      if (approval && run) applyDecision(approval, run, allow === true, event.seq);
      if (run) setBackgroundStatus(run, "running");
      // An answer, allowed or denied, lets its Run work again: a deny rejects
      // this one action and the Run continues without the User's consent. The
      // approval no longer waits either way.
      if (run) {
        const owner = runChats.get(run);
        if (owner && !quietRuns.has(run) && !isSubagentRun(run)) {
          holdChatRun(owner, run, "running");
        }
      }
      forgetAttention(setChatState, approval);
      return;
    }
    // A wait ended and its Run works again: a User gave the screen back, or
    // answered the takeover request. The record names why, and the page does
    // not need the screen's own event to clear the Card.
    if (event.kind === "neha.run.resumed") {
      if (!run) return;
      const owner = runChats.get(run) ?? null;
      if (owner !== null && isBoardConversation(owner)) {
        setBoardContentEvents((count) => count + 1);
      }
      forgetAnswerable("takeovers", run);
      resumeScreenWait(run);
      return;
    }
    // A Run stood aside for the User's screen, or its User answered the wait:
    // the page keeps the wait the record names and moves the Run's place with
    // it, so the Chat's mark and the takeover Card follow without a read.
    if (event.kind === "neha.run.waiting") {
      if (!run) return;
      if (isSubagentRun(run)) {
        setBackgroundStatus(run, "waiting");
        return;
      }
      // The wait names no Chat, so only a Run the page already places, or the
      // Run it follows, has a Chat to show the wait in.
      const owner = runChats.get(run) ?? (isFollowing(run) ? activeId() : null);
      if (owner === null) return;
      noteRun(run, owner);
      if (isBoardConversation(owner)) {
        setBoardContentEvents((count) => count + 1);
      }
      const reason =
        event.data.reason === "control"
          ? "control"
          : event.data.reason === "takeover"
            ? "takeover"
            : null;
      if (reason === null) return;
      if (event.data.answer === "not_now") {
        // The User declined: the Run continues without them.
        forgetAnswerable("takeovers", run);
        resumeScreenWait(run);
        return;
      }
      const text = typeof event.data.text === "string" ? event.data.text : null;
      const request = typeof event.data.request === "string" ? event.data.request : null;
      const answer = event.data.answer === "take_control" ? "take_control" : null;
      // A wait for control that an accepted takeover became carries its
      // answer; a takeover request stays shown until its claim succeeds.
      const wait: RunWait =
        reason === "control"
          ? { reason: "control", text: null, answer, request }
          : { reason: "takeover", text, answer, request };
      setWait(setChatState, run, wait);
      // The Space's attention list decides whether this takeover request is
      // answerable; the record event names it now, and a Group or Board's
      // debounced read confirms or withdraws the identity. A private Chat's
      // event already owns the answer, so it does not spend a whole calibration on it.
      if (reason === "takeover") rememberAnswerable("takeovers", run, owner);
      else forgetAnswerable("takeovers", run);
      if (reason === "takeover" && (isGroupConversation(owner) || isBoardConversation(owner))) {
        queueAttentionRefresh();
      }
      holdChatRun(owner, run, "waiting");
      if (activeId() === owner) {
        const current = chatState.activeChat;
        if (current && current.active_run !== run) {
          updateChat({ activeChat: { ...current, active_run: run } });
        }
        // A followed Run that stands aside moves to its wait; a page that
        // followed nothing starts following the Run that stopped.
        if (followed?.run === run) advanceRun(run, "waiting");
        else if (!followed) followRun(run, "waiting");
      }
      return;
    }

    // A screen changed hands. When its User is done, every Run of that Bot
    // that stood aside for the screen works again; a wait for an Approval
    // names no screen and keeps its Card.
    if (event.kind === "neha.computer.control") {
      const action = typeof event.data.action === "string" ? event.data.action : "";
      const bot = typeof event.data.bot === "string" ? event.data.bot : null;
      if (action === "released" || action === "expired" || action === "moved") {
        for (const [waitingRun, wait] of Object.entries(chatState.waits)) {
          if (wait.reason !== "control") continue;
          const owner = runChats.get(waitingRun) ?? null;
          if (owner === null || (bot !== null && botOfChat(owner) !== bot)) continue;
          resumeScreenWait(waitingRun);
        }
      }
      return;
    }

    if (event.kind === "neha.vault.requested") {
      const request = vaultRequested(event);
      if (!request) return;
      if (isBoardConversation(request.chat)) {
        setBoardContentEvents((count) => count + 1);
      }
      if (!isSubagentRun(request.run) && isBackgroundRun(request.run)) {
        subagentRuns.add(request.run);
      }
      const subagent = isSubagentRun(request.run);
      noteRun(request.run, request.chat);
      if (subagent) setBackgroundStatus(request.run, "waiting");
      holdChatRun(request.chat, request.run, "waiting");
      // Every credential request that waits is its own entry, wherever it runs.
      noteVaultRequest(request);
      rememberRequest(setChatState, request);
      rememberAnswerable("requests", request.request, request.chat);
      applyRequestEvents();
      if (subagent) {
        // A Subagent's own request still shows its Card where the User reads
        // the Chat, but it holds no place in the Chat's projection or Composer.
        if (request.chat === activeId()) {
          showCredential(setChatState, request);
          applyRequestEvents();
        }
        return;
      }
      if (request.chat !== activeId()) return;
      showCredential(setChatState, request);
      applyRequestEvents();
      // The Run stops here until the User answers, and no longer holds a place.
      if (isFollowing(request.run)) advanceRun(request.run, "waiting");
      else if (!followed) followRun(request.run, "waiting");
      else if (followed.step === "queued") void refreshRunPlace(followed.run);
      return;
    }
    if (event.kind === "neha.vault.saved") {
      const request = typeof event.data.request === "string" ? event.data.request : null;
      if (request === null) {
        // An entry saved from the CLI answers no Card; the Settings list reads
        // the entry it added.
        void refreshVault();
        return;
      }
      const target =
        chat ?? chatState.requests[request]?.chat ?? (run ? runChats.get(run) : undefined) ?? null;
      if (target !== null && isBoardConversation(target)) {
        setBoardContentEvents((count) => count + 1);
      }
      forgetAnswerable("requests", request);
      requestEvents.set(request, { seq: event.seq, answer: "saved" });
      applyCredentialAnswer(request, "saved", null, event.seq);
      applyRequestEvents();
      void refreshVault();
      return;
    }
    if (event.kind === "neha.vault.request_granted") {
      // A User granted a saved entry instead of filling one. The record event
      // names the request, the Run it releases, and the entry it chose.
      const data = event.data;
      const target =
        chat ?? chatState.requests[data.request]?.chat ?? runChats.get(data.run) ?? null;
      if (target !== null && isBoardConversation(target)) {
        setBoardContentEvents((count) => count + 1);
      }
      forgetAnswerable("requests", data.request);
      requestEvents.set(data.request, {
        seq: event.seq,
        answer: "granted",
        grantedEntry: data.entry,
      });
      applyCredentialAnswer(data.request, "granted", data.run, event.seq, data.entry);
      applyRequestEvents();
      // A persistent grant changes the entries' Bots; a one-Run grant only
      // the Run. Both keep the listing's last use current.
      void refreshVault();
      return;
    }
    if (event.kind === "neha.vault.declined") {
      const request = typeof event.data.request === "string" ? event.data.request : null;
      if (request === null) return;
      const declinedRun = typeof event.data.run === "string" ? event.data.run : null;
      const target =
        chat ??
        chatState.requests[request]?.chat ??
        (declinedRun ? runChats.get(declinedRun) : undefined) ??
        null;
      if (target !== null && isBoardConversation(target)) {
        setBoardContentEvents((count) => count + 1);
      }
      forgetAnswerable("requests", request);
      requestEvents.set(request, { seq: event.seq, answer: "declined" });
      applyCredentialAnswer(request, "declined", declinedRun, event.seq);
      applyRequestEvents();
      return;
    }
    if (event.kind === "neha.vault.removed") {
      // A removal, from this page or another client, changes the entries the
      // Settings section lists.
      void refreshVault();
      return;
    }
    if (event.kind === "neha.vault.updated") {
      // A change to an entry, from this page or another client, reaches the
      // dialog the same way a removal does.
      void refreshVault();
      return;
    }
    if (event.kind === "neha.vault.used") {
      // The Vault in Settings shows when a Bot last used an entry.
      if (settingsOpen()) void refreshVault();
      return;
    }
    if (chat && activeId() === chat) {
      queueRefresh();
    }
  }

  // A Run the page heard about ended: its Chat keeps whatever else holds it,
  // and the approvals it waited for no longer need attention.
  function settleChat(
    chat: string | undefined,
    run: string,
    outcome: RunOutcome,
    usage: Usage | null = null,
  ) {
    if (!chat) return;
    if (isSubagentRun(run)) return;
    const previous = groupActivities()[run] ?? null;
    endRun(chat, run, outcome);
    forgetRunAttention(setChatState, run);
    // A Chat on screen keeps a stopped Run's quiet row even when the page
    // follows a newer queued Run: a stop's end may arrive after the send's
    // answer, and the end is the only trace of the work.
    if (activeId() !== chat) return;
    if (outcome.stopped) {
      const source =
        activity()?.run === run
          ? activity()
          : (previous ?? (stoppedActivity()?.run === run ? stoppedActivity() : activity()));
      setStoppedActivity(stopActivity(source, run, planOf(run), usage));
      return;
    }
    // A failure stays in the header and as one line in the stream, but only
    // once nothing else holds the Chat: a sibling Run that still works
    // outranks the one that ended.
    if (!followed && outcome.failed && projectRuns(chatState, chat, isSubagentRun) === "failed") {
      setActivity((current) => failActivity(current, run, outcome.error, planOf(run), usage));
      updateGroupActivity(run, (current) =>
        failActivity(current, run, outcome.error, planOf(run), usage),
      );
    }
  }

  // Applies a decision the page heard about. Either answer lets the Run work
  // again: a deny rejects the waiting action alone, and the Run continues.
  function applyDecision(approval: string, run: string, allowed: boolean, seq?: string) {
    answerApproval(setChatState, approval, allowed, seq);
    answerGroupApproval(approval, allowed);
    if (!isFollowing(run)) return;
    resumeRun(run);
  }

  function applyQuestionEvents() {
    if (questionEvents.size === 0) return;
    setChatState((draft) => {
      for (const [id, event] of questionEvents) applyQuestionEvent(draft.questions, id, event);
    });
  }

  function adoptQuestions(questions: QuestionView[]) {
    setChatState((draft) => {
      draft.questions = mergeQuestions(questions, draft.questions);
      for (const [id, event] of questionEvents) applyQuestionEvent(draft.questions, id, event);
    });
  }

  function applyApprovalEvents() {
    if (approvalEvents.size === 0) return;
    setChatState((draft) => {
      for (const [id, event] of approvalEvents) {
        const apply = (card: Approval) => {
          if (isOlderSeq(event.seq, card.seq)) return;
          if (event.decided !== undefined) card.decided = event.decided;
          if (event.expired) card.expired = true;
          card.seq = event.seq;
        };
        for (const card of draft.approvals) if (card.approval === id) apply(card);
        for (const cards of Object.values(draft.groupApprovals))
          for (const card of cards)
            if (card.approval === id) {
              if ("run" in card) apply(card);
              else if (event.expired) card.expired = true;
            }
        const pending = draft.pending[id];
        if (pending) apply(pending);
      }
    });
  }

  function applyRequestEvents() {
    if (requestEvents.size === 0) return;
    setChatState((draft) => {
      for (const [id, event] of requestEvents) {
        const apply = (card: VaultRequest) => {
          if (isOlderSeq(event.seq, card.seq)) return;
          if (event.answer) {
            card.saved = event.answer === "saved";
            card.declined = event.answer === "declined";
            if (event.grantedEntry) card.granted_entry = event.grantedEntry;
          }
          if (event.expired) card.expired = true;
          card.seq = event.seq;
        };
        for (const card of draft.credentials) if (card.request === id) apply(card);
        const pending = draft.requests[id];
        if (pending) apply(pending);
        delete draft.requests[id];
      }
    });
  }

  // Answers one approval. The card waits for the Space and keeps the verdict.
  async function decideApproval(
    approval: Approval | ApprovalAudienceView,
    allow: boolean,
    lasting: boolean,
  ) {
    if (chatState.deciding) return;
    const generation = runGeneration;
    updateChat({ deciding: approval.approval });
    updateShell({ error: null });
    try {
      // The owner's first-use answer for the owner's own Computer sets that
      // machine's policy even in a shared container.
      const machineOwnerFirstUse =
        "reason" in approval &&
        approval.reason === "first_use_local" &&
        chatState.computers.some(
          (computer) => computer.id === approval.computer && computer.owner === account()?.id,
        );
      const decision = await commands.command("approval_decide", {
        approval: approval.approval,
        allow,
        lasting:
          lastsInConversation(approvalConversation(approval)) || machineOwnerFirstUse
            ? lasting
            : false,
      });
      if (generation !== runGeneration) return;
      if (decision.status === "expired") forgetAttention(setChatState, decision.approval);
      else applyDecision(decision.approval, decision.run, decision.status === "allowed");
    } catch (reason) {
      if (generation === runGeneration) updateShell({ error: reason });
    } finally {
      if (generation === runGeneration) updateChat({ deciding: null });
    }
  }

  // Sends one Question answer. The Record's decision event updates the Card;
  // the page does not invent an answer while the command is in flight.
  async function decideQuestion(question: QuestionView, decision: QuestionDecision) {
    if (chatState.decidingQuestion) return;
    const generation = runGeneration;
    updateChat({ decidingQuestion: question.question });
    updateShell({ error: null });
    try {
      await commands.command("question_decide", {
        question: question.question,
        decision,
      });
    } catch (reason) {
      if (generation === runGeneration) updateShell({ error: reason });
    } finally {
      if (generation === runGeneration) updateChat({ decidingQuestion: null });
    }
  }

  // The Run Stop ends: the followed work, or the predecessor still working
  // while the page follows a newly queued Run.
  function stopTarget(): string | null {
    if (!followed || isSubagentRun(followed.run)) return null;
    const currentChat = activeId();
    const step = currentChat ? chatState.runs[currentChat]?.active[followed.run] : undefined;
    if (step === "running" || step === "waiting") return followed.run;
    return workingPredecessor();
  }

  // Stops the target Run. The record ends it as cancelled; a stop is never an
  // approval answer, so it goes through its own command.
  async function stopRun() {
    const run = stopTarget();
    if (!run || chatState.stopping) return;
    const generation = runGeneration;
    updateChat({ stopping: true });
    updateShell({ error: null });
    try {
      await commands.command("run_stop", { run });
      if (generation !== runGeneration || settledRuns.has(run)) return;
      const usage = acceptedUsage(run);
      // The event that carries the end may land after this answer; settling the
      // Run here keeps the row visible either way. A followed Run still holds
      // the live card; a predecessor the queued Run waits behind is settled on
      // the non-followed path, while the card that holds its work is still
      // here, so the stopped row keeps what it did.
      if (isFollowing(run)) {
        finishFollowing(run, { failed: false, stopped: true, error: null }, usage);
      } else {
        settledRuns.add(run);
        settleChat(
          runChats.get(run) ?? activeId() ?? undefined,
          run,
          {
            failed: false,
            stopped: true,
            error: null,
          },
          usage,
        );
        forgetPlan(run);
      }
      queueRefresh();
    } catch (reason) {
      if (generation === runGeneration) {
        updateShell({ error: reason });
        queueRefresh();
      }
    } finally {
      if (generation === runGeneration) updateChat({ stopping: false });
    }
  }

  // Reads the caller's Vault: the entries the Settings section lists and the
  // credential requests that still wait for the reader. A failed read answers
  // null, so the page keeps what its events told it.
  async function readVault(): Promise<VaultList | null> {
    try {
      return await commands.command("vault_list", {});
    } catch {
      return null;
    }
  }

  // Reads one Chat's credential request Cards, answered ones included, so a
  // verdict outlives the visit that gave it. A failed read answers null.
  async function readChatVault(chat: string): Promise<VaultList | null> {
    try {
      return await commands.command("vault_list", { chat });
    } catch {
      return null;
    }
  }

  // Every Question in one Conversation, including its recorded outcome. An old
  // Space has no such read, so its live Question events remain the only source.
  async function readQuestions(conversation: string): Promise<QuestionView[] | null> {
    try {
      return await commands.command("question_list", { conversation });
    } catch {
      return null;
    }
  }

  // Takes the Space's word about the Vault: the entries, and the credential
  // requests that still wait. The read says nothing about a request this page
  // already watched being answered, so that one stays away; the Cards of the
  // Chat on screen are read on their own, with their answers.
  function adoptVault(list: VaultList) {
    const waiting = list.requests.filter(
      (request) => !isRequestAnswered(request) && !answeredRequests.has(request.request),
    );
    for (const request of waiting) noteVaultRequest(request);
    adoptVaultEntries(list.entries);
    setChatState((draft) => {
      for (const request of waiting) draft.requests[request.request] = { ...request };
    });
    applyRequestEvents();
  }

  // A newer whole-Vault read may add or reaffirm a request while an older
  // calibration is still on its way. The revision lets that calibration prune
  // only the requests that have not changed since its own read began.
  function noteVaultRequest(request: VaultRequest) {
    vaultRequestRevisions.set(request.request, ++vaultRequestsRevision);
  }

  function pruneCalibrationRequests(waitingRequests: string[], sent?: Map<string, number>) {
    const waiting = new Set(waitingRequests);
    setChatState((draft) => {
      for (const [id] of Object.entries(draft.requests)) {
        if (waiting.has(id)) continue;
        if (sent) {
          const revision = sent.get(id);
          if (revision === undefined || (vaultRequestRevisions.get(id) ?? 0) !== revision) {
            continue;
          }
        }
        delete draft.requests[id];
        vaultRequestRevisions.delete(id);
      }
    });
  }

  // Reads the Vault again after the record says an entry or a request changed.
  // Event-driven reads publish the same status as Settings' explicit read, so
  // a superseded Settings answer leaves the newer event's status untouched.
  async function refreshVault(): Promise<VaultRefreshResult> {
    const request = ++vaultRequest;
    updateSettings({ vaultStatus: "loading" });
    const list = await readVault();
    if (request !== vaultRequest) return "superseded";
    if (!list) {
      updateSettings({ vaultStatus: "error" });
      return "error";
    }
    adoptVault(list);
    updateSettings({ vaultStatus: "ready" });
    return "ready";
  }

  // Applies an answer this page sent or heard about: the Card keeps the verdict,
  // the request stops waiting, and the Run it held either works again or ends.
  function applyCredentialAnswer(
    request: string,
    answer: "saved" | "declined" | "granted",
    run?: string | null,
    seq?: string,
    grantedEntry?: string | null,
  ) {
    const known = chatState.requests[request];
    answeredRequests.add(request);
    vaultRequestRevisions.delete(request);
    setChatState((draft) => {
      delete draft.requests[request];
      const card = draft.credentials.find((candidate) => candidate.request === request);
      if (!card) return;
      card.saved = answer === "saved";
      card.declined = answer === "declined";
      if (grantedEntry) card.granted_entry = grantedEntry;
      if (seq) card.seq = seq;
    });
    const held = run ?? known?.run ?? null;
    if (!held) return;
    // Only the Run still waiting on this exact request works again: an answer
    // that arrives after the record ended its Run must leave the settled
    // projection alone, and one that arrives after the Run began waiting on a
    // newer request must not overwrite that wait.
    if (settledRuns.has(held)) return;
    if (known === undefined || known.run !== held) return;
    const chat = runChats.get(held) ?? known.chat;
    if (chatState.runs[chat]?.active[held] !== "waiting") return;
    // The User answered, so the Run works again; the record writes the rest. A
    // decline releases the Run the same way: the Space resumes it instead of
    // failing it, so the Chat it works in stops reading as waiting even when
    // this page follows another one, and the page resumes following the Run on
    // screen as it does after a save.
    holdChatRun(chat, held, "running");
    if (isFollowing(held)) resumeRun(held);
  }

  // Answers one credential request with the values the User typed. A secret
  // leaves with the command and is never kept on this page.
  async function saveCredential(request: VaultRequest, submission: CredentialSubmission) {
    if (chatState.answering) return;
    const generation = runGeneration;
    updateChat({ answering: request.request });
    updateShell({ error: null });
    try {
      // A single value saved for good keeps the shape every older Space
      // understands. A schema-shaped field set, a one-off entry, or a reuse
      // grant uses the scoped command, which an older Space refuses outright
      // instead of saving the answer with the wrong scope.
      const legacy =
        submission.value !== undefined &&
        submission.secrets === undefined &&
        submission.values === undefined &&
        !submission.ephemeral;
      let answer: VaultSubmitResult;
      if (legacy) {
        answer = await commands.command("vault_submit", {
          request: request.request,
          value: submission.value ?? "",
        });
      } else {
        const input: VaultSubmission = {
          request: request.request,
          ephemeral: submission.ephemeral,
        };
        if (submission.value !== undefined) input.value = submission.value;
        if (submission.secrets !== undefined) input.secrets = submission.secrets;
        if (submission.values !== undefined) input.values = submission.values;
        answer = await commands.command("vault_submit_scoped", input);
      }
      if (generation !== runGeneration) return;
      if (answer.status === "expired") {
        setChatState((draft) => {
          delete draft.requests[answer.request];
        });
      } else {
        applyCredentialAnswer(answer.request, "saved", answer.run);
        void refreshVault();
      }
    } catch (reason) {
      if (generation === runGeneration) updateShell({ error: reason });
    } finally {
      if (generation === runGeneration) updateChat({ answering: null });
    }
  }

  // Answers one credential request with a saved entry the User chose. A
  // persistent grant also lets the Bot use that entry from now on.
  async function grantCredential(request: VaultRequest, entry: string, persistent: boolean) {
    if (chatState.answering) return;
    const generation = runGeneration;
    updateChat({ answering: request.request });
    updateShell({ error: null });
    try {
      const input: VaultSubmission = {
        request: request.request,
        grant: { entry, persistent },
        ephemeral: false,
      };
      const answer = await commands.command("vault_submit_scoped", input);
      if (generation !== runGeneration) return;
      if (answer.status === "expired") {
        setChatState((draft) => {
          delete draft.requests[answer.request];
        });
      } else {
        applyCredentialAnswer(answer.request, "granted", answer.run, undefined, entry);
        void refreshVault();
      }
    } catch (reason) {
      if (generation === runGeneration) updateShell({ error: reason });
    } finally {
      if (generation === runGeneration) updateChat({ answering: null });
    }
  }

  // Declines one credential request; the Run resumes with the refusal.
  async function declineCredential(request: VaultRequest) {
    if (chatState.answering) return;
    const generation = runGeneration;
    updateChat({ answering: request.request });
    updateShell({ error: null });
    try {
      const answer = await commands.command("vault_decline", {
        request: request.request,
      });
      if (generation !== runGeneration) return;
      if (answer.status === "expired") {
        setChatState((draft) => {
          delete draft.requests[answer.request];
        });
      } else applyCredentialAnswer(answer.request, "declined", answer.run);
    } catch (reason) {
      if (generation === runGeneration) updateShell({ error: reason });
    } finally {
      if (generation === runGeneration) updateChat({ answering: null });
    }
  }

  // Answers every card that still waits, one answer after another: the page
  // sends one decision at a time, and each card takes its own outcome. A solo
  // Group or Board reaches this path like a Chat; a bulk answer stays one-time.
  async function allowAllApprovals(cards: Approval[]) {
    for (const approval of cards) {
      // A cross-Computer pivot is a one-time consent by design; a bulk answer
      // must not carry it, so its card stays for the User.
      if (approval.reason !== "cross_computer_pivot") {
        await decideApproval(approval, true, false);
      }
    }
  }

  // Applies the state a takeover answer leaves. The answer may have been
  // stale, so the page reads the wait the Space returns instead of applying
  // the button the User pressed.
  function applyTakeoverState(run: string, decision: TakeoverDecision) {
    const waiting = decision.waiting ?? null;
    const intent = takeoverIntent();
    if (
      intent?.run === run &&
      (waiting === null || waiting.request !== intent.request || waiting.answer === "not_now")
    ) {
      setTakeoverIntent(null);
    }
    if (waiting === null) {
      // The request is over and the Run works again.
      forgetAnswerable("takeovers", run);
      resumeScreenWait(run);
      return;
    }
    // The answer names the wait the Space still holds for this User, so it is
    // answerable until a later read says otherwise.
    setWait(setChatState, run, waiting);
    const owner = runChats.get(run) ?? chatState.activeChat?.id ?? null;
    if (waiting.reason === "takeover") rememberAnswerable("takeovers", run, owner ?? "");
    else forgetAnswerable("takeovers", run);
    if (owner !== null) holdChatRun(owner, run, "waiting");
  }

  function takeoverCanControl(localComputerId: string | null | undefined): boolean {
    return computerCanControl(
      chatState.activeComputer,
      chatState.activeBot,
      account()?.id ?? "",
      localComputerId,
    );
  }

  function takeoverWasCancelled(run: string, request?: string): boolean {
    const cancellation = takeoverCancellation.current;
    return (
      cancellation !== null &&
      cancellation.run === run &&
      (request === undefined || cancellation.request === request)
    );
  }

  function clearTakeoverCancellation(run: string) {
    if (takeoverCancellation.current?.run === run) takeoverCancellation.current = null;
  }

  function clearTakeoverIntent(run?: string) {
    setTakeoverIntent((intent) =>
      intent !== null && (run === undefined || intent.run === run) ? null : intent,
    );
  }

  function takeoverUnavailableError(): { key: "chat.takeover.unavailable" } {
    return { key: "chat.takeover.unavailable" };
  }

  async function sendTakeoverAnswer(
    run: string,
    request: string,
    takeControl: boolean,
    generation: number,
    unavailable = false,
  ): Promise<TakeoverDecision | null> {
    const decision = await commands.command("takeover_decide", {
      run,
      request,
      take_control: takeControl,
    });
    if (generation !== runGeneration) return null;
    applyTakeoverState(run, decision);
    if (unavailable) updateShell({ error: takeoverUnavailableError() });
    return decision;
  }

  // Answers one takeover request. The answer names the request it answers, so
  // a delayed press cannot answer a later Card. Take control also opens the
  // Bot's screen and claims it once its picture is live, so the User can start
  // on it; the Run resumes when the screen is given back.
  async function decideTakeover(
    run: string,
    takeControl: boolean,
    localComputerId?: string | null,
    unavailable = false,
  ) {
    if (chatState.takeover) return;
    const request = chatState.waits[run]?.request ?? null;
    if (!request) {
      // A record written before a request had an identity cannot be answered
      // from this page; reloading the Chat reads a request it can name.
      updateShell({ error: new Error(t("chat.takeover.stale")) });
      return;
    }
    // The Space refuses a Local screen that lost control, but accepting first
    // would leave the Run waiting for a claim this client cannot make. Check
    // the same grant the Screen uses before recording the answer.
    if (takeControl && !takeoverCanControl(localComputerId)) {
      updateShell({ error: takeoverUnavailableError() });
      return;
    }
    const generation = runGeneration;
    const chat = chatState.activeChat;
    takeoverCancellation.current = null;
    if (takeControl) setTakeoverIntent({ run, request });
    updateChat({ takeover: { run, request, takeControl } });
    updateShell({ error: null });
    try {
      const decision = await sendTakeoverAnswer(run, request, takeControl, generation, unavailable);
      if (!decision) return;
      // Claim the screen only for the answer the User pressed on a request
      // that is still taking control.
      if (takeControl && decision.status === "taking_control") {
        const waiting = chatState.waits[run];
        const lost = takeoverWasCancelled(run, request) || !takeoverCanControl(localComputerId);
        if (lost) {
          // Withdraw an acceptance that cannot reach a Screen. Not now is
          // valid after Take control and resumes the Run without the User.
          if (waiting?.request === request && waiting.answer === "take_control") {
            await sendTakeoverAnswer(run, request, false, generation, true);
          } else {
            updateShell({ error: takeoverUnavailableError() });
          }
          setTakeoverClaim(false);
          setScreenOpen(false);
          return;
        }
        if (chat && chatState.activeChat?.id === chat.id) {
          setTakeoverClaim(true);
          setScreenOpen(true);
        }
      }
    } catch (reason) {
      if (generation !== runGeneration) return;
      const lost = unavailable || takeoverWasCancelled(run);
      if (takeControl && takeoverWasCancelled(run, request)) {
        const waiting = chatState.waits[run];
        if (
          waiting?.reason === "takeover" &&
          waiting.request === request &&
          waiting.answer !== "not_now"
        ) {
          // The Space may have refused the acceptance because the grant had
          // already gone, or the answer may have been lost after it landed.
          // Not now is safe in both cases and keeps the Run from waiting for a
          // claim this client can no longer make.
          try {
            await sendTakeoverAnswer(run, request, false, generation, true);
            return;
          } catch (withdrawReason) {
            updateShell({
              error: `${t("chat.takeover.unavailable")} ${messageFor(withdrawReason)}`,
            });
            return;
          }
        }
      }
      updateShell({
        error: lost ? `${t("chat.takeover.unavailable")} ${messageFor(reason)}` : reason,
      });
    } finally {
      if (generation === runGeneration) {
        updateChat({ takeover: null });
        clearTakeoverCancellation(run);
      }
    }
  }

  // The Chat page knows whether this desktop is the Computer itself. When
  // that identity or the daemon's grant changes, cancel an acceptance that can
  // no longer reach the Screen instead of leaving its Run waiting.
  async function cancelTakeover(
    run: string,
    request: string,
    localComputerId: string | null | undefined,
  ) {
    const decision = untrack(() => {
      const intent = takeoverIntent();
      if (!intent || intent.run !== run || intent.request !== request) return "ignore" as const;
      const waiting = chatState.waits[run];
      if (takeoverCanControl(localComputerId)) return "ignore" as const;
      const pending = chatState.takeover;
      if (pending?.run === run && pending.request === request && pending.takeControl) {
        return "cancel-inflight" as const;
      }
      return waiting?.answer === "take_control" ? ("withdraw" as const) : ("ignore" as const);
    });
    if (decision === "ignore") return;
    if (decision === "cancel-inflight") {
      takeoverCancellation.current = { run, request };
      updateShell({ error: takeoverUnavailableError() });
      return;
    }
    setTakeoverClaim(false);
    setScreenOpen(false);
    await untrack(() => decideTakeover(run, false, localComputerId, true));
  }

  // Reads the place of the Run this page follows, once, from the record.
  async function refreshRunPlace(run: string) {
    if (!isFollowing(run) || settledRuns.has(run)) return;
    const generation = runGeneration;
    const sent = beginPlanRead(run);
    try {
      const view = await commands.command("run_show", { run }, 10_000);
      if (generation !== runGeneration || !isFollowing(run)) return;
      applyRunView(view, sent);
      if (view.status !== "queued" && view.status !== "running") queueRefresh();
    } catch {
      // A Run that is gone leaves the finish event to settle the Chat.
    }
  }

  // Coalesces the authoritative attention reads a Group Question or an
  // authority change asks for. The Space decides who may answer; the browser
  // never derives a Group's role rule.
  let attentionRefreshTimer: number | null = null;
  // A Space that rejected attention_list once predates the command. The
  // session keeps using the reads it has instead of closing its command
  // connection again on every snapshot.
  let attentionUnsupported = false;
  function queueAttentionRefresh() {
    if (attentionRefreshTimer !== null) return;
    attentionRefreshTimer = window.setTimeout(() => {
      attentionRefreshTimer = null;
      // The read goes through the record feed so an event that lands while the
      // reads run is replayed over their answer, and so one session's queued
      // calibration cannot write into the next.
      record().queueCalibrate();
    }, 120);
  }
  function clearAttentionRefresh() {
    if (attentionRefreshTimer === null) return;
    window.clearTimeout(attentionRefreshTimer);
    attentionRefreshTimer = null;
  }
  // The Space's authoritative identity for one request: calibration writes the
  // whole table, a record event adds the one request the Space just sent, and
  // an answer or expiry takes it away. Ordinary projection reads never touch it.
  function rememberAnswerable(kind: keyof AttentionIdentities, id: string, conversation: string) {
    if (kind === "takeovers") takeoverRevisions.set(id, ++takeoverRevision);
    setChatState((draft) => {
      draft.attention[kind][id] = conversation;
    });
  }
  function forgetAnswerable(kind: keyof AttentionIdentities, id: string | null) {
    if (!id) return;
    if (kind === "takeovers") takeoverRevisions.set(id, ++takeoverRevision);
    setChatState((draft) => {
      delete draft.attention[kind][id];
    });
  }

  // Coalesces the record reads a burst of events asks for.
  function queueRefresh() {
    if (refreshTimer !== null) {
      refreshAgain = true;
      return;
    }
    refreshTimer = window.setTimeout(() => {
      refreshTimer = null;
      const chat = activeConversation();
      const refresh = chat ? refreshActive(chat, runGeneration) : Promise.resolve();
      void refresh.finally(() => {
        if (refreshAgain) {
          refreshAgain = false;
          queueRefresh();
        }
      });
    }, 50);
  }

  // Opens a view from the roster or a library's own Back. On a phone a surface
  // the shell selects is a step of its own, so the history gets an entry for
  // it: the system Back then leaves the library for the surface before it
  // rather than skipping it.
  async function loadPreviews(conversations: Conversation[]) {
    const generation = ++previewLoad;
    if (conversations.length === 0) {
      if (generation === previewLoad) updateChat({ previews: {} });
      return;
    }
    const before = new Map(
      conversations.map((conversation) => [conversation.id, chatState.previews[conversation.id]]),
    );
    const previews: Record<string, Preview> = {};
    for (const chat of conversations) {
      try {
        const messages = isGroup(chat)
          ? await commands.command("conversation_read", { conversation: chat.id })
          : await commands.command("chat_read", { chat: chat.id });
        const last = messages.at(-1);
        previews[chat.id] = last ? previewOf(last) : null;
      } catch {
        previews[chat.id] = { error: true };
      }
    }
    if (generation !== previewLoad) return;
    setChatState((draft) => {
      for (const chat of conversations) {
        // A live event may have written a newer preview while this read ran.
        const next = previews[chat.id];
        if (next !== undefined && draft.previews[chat.id] === before.get(chat.id)) {
          draft.previews[chat.id] = next;
        }
      }
    });
  }

  // Opens the Chat a Bot names. A Bot's Chat exists for as long as the Bot
  // does, so a Chat this page has not read yet still opens by the identifier
  // the Bot carries: the reads answer with the record's own projection. A Chat
  // the Space refuses shows its refusal in the Chat's place.
  async function openBotChat(bot: Bot, options: { leaveSettingsTo?: (chat: Chat) => void } = {}) {
    const known = chatState.chats.find((chat) => chat.bot === bot.id);
    setView("chats");
    if (known !== undefined) {
      options.leaveSettingsTo?.(known);
      // Choosing a Chat is a step of its own: the phone's history gets an entry,
      // so its system Back closes the Chat the way the page's own Back does.
      remember({
        chat: known.id,
        view: "chats",
        settings: false,
        search: false,
        section: null,
        bot: null,
      });
      await selectChat(known);
      return;
    }
    try {
      const navigation = navigationGeneration;
      const opened = await commands.command("chat_open", { bot: bot.id });
      if (
        navigation !== navigationGeneration ||
        !chatState.bots.some((known) => known.id === bot.id)
      ) {
        return;
      }
      const chat = opened.chat;
      seedChats([chat]);
      if (!chatState.chats.some((held) => held.id === chat.id)) {
        updateChat({
          chats: [...chatState.chats, chat].sort((left, right) => left.id.localeCompare(right.id)),
        });
      }
      options.leaveSettingsTo?.(chat);
      remember({
        chat: chat.id,
        view: "chats",
        settings: false,
        search: false,
        section: null,
        bot: null,
      });
      await selectChat(chat);
    } catch (reason) {
      // A Bot the Space no longer allows shows its refusal where the Chat would
      // have been; reading the Bot list again takes the row off the roster, so
      // a stale row cannot be pressed twice.
      updateShell({ error: reason });
      void refreshBots();
    }
  }

  async function selectConversation(
    conversation: Conversation,
    focus?: string | null,
    message?: string | null,
    thread?: string | null,
  ) {
    // The Chat on screen keeps its view (and its apps' frames) until they close.
    paneHandoff.handOffChat(conversation.id);
    const generation = ++runGeneration;
    navigationGeneration += 1;
    const computerGeneration = computerChangeGeneration;
    followed = null;
    reset();
    usageLedger.clear();
    usageRefreshes.clear();
    usageRefreshScheduled.clear();
    // The reader left the Chat that was open: no read of it is on its way, so
    // what the page kept live for it retires before the new Chat's read lands.
    if (chatState.activeChat) forgetLiveChat(chatState.activeChat.id);
    const group = isGroup(conversation) ? conversation : null;
    const chat = isGroup(conversation) ? null : conversation;
    updateChat({
      activeChat: chat,
      activeGroup: group,
      messages: [],
      conversationLoaded: false,
      files: {},
      approvals: [],
      groupApprovals: chatState.groupApprovals,
      credentials: [],
      activeBot: null,
      activeComputer: null,
      submitting: false,
      queue: null,
      deciding: null,
      answering: null,
    });
    updateShell({ error: null });
    // A Group Card names the machine it runs on and may ask that machine's
    // owner to allow every Bot there, so a Group open loads the owner's
    // Computer list. A Chat's Bot page already loads it, and a shared Bot's
    // page never sends the Bot owner's commands.
    if (isGroup(conversation) || isBoardConversation(conversation.id)) void refreshComputers();
    setFocus(focus ?? null);
    setFocusMessage(message ?? null);
    // Opening a Chat answers its new activity, and a deferred Group unread
    // for this Conversation must not come back from calibration.
    pendingUnknownUnread.delete(conversation.id);
    setChatState((draft) => {
      draft.unread[conversation.id] = false;
    });
    finishInitialOpen();
    try {
      let messages: Message[];
      let approvals: GroupApproval[];
      let answered: Conversation;
      let files: FileSummary[] = [];
      let bot: BotResult | null = null;
      let vault: VaultList | null = null;
      let questions: QuestionView[] | null = null;
      if (isGroup(conversation)) {
        const [read, cards, shown, listed, asked, requests] = await Promise.all([
          commands.command("conversation_read", { conversation: conversation.id }),
          commands.command("approval_list", { chat: conversation.id }),
          commands.command("group_show", { group: conversation.id }),
          commands.command("file_list", { chat: conversation.id }),
          readQuestions(conversation.id),
          readChatVault(conversation.id),
        ]);
        messages = read;
        approvals = cards;
        answered = { ...conversation, ...shown };
        files = listed;
        questions = asked;
        vault = requests;
      } else {
        const [read, listed, cards, known, credentials, asked] = await Promise.all([
          commands.command("chat_read", { chat: conversation.id }),
          commands.command("file_list", { chat: conversation.id }),
          commands.command("approval_list", { chat: conversation.id }),
          conversation.bot_usable === false
            ? Promise.resolve(null)
            : commands.command("bot_show", { bot: conversation.bot }),
          readChatVault(conversation.id),
          readQuestions(conversation.id),
        ]);
        messages = read;
        files = listed;
        approvals = cards;
        bot = known;
        vault = credentials;
        questions = asked;
        answered = bot?.chat ? { ...conversation, ...bot.chat } : conversation;
      }
      if (generation !== runGeneration) return;
      const computerChanged = computerGeneration !== computerChangeGeneration;
      // The answer about the Bot names its Chat too, and it is the newest word
      // about what that Chat does: the page takes it over the list's copy, so
      // the header, the badge and the composer all read the same projection.
      const shown = withCards(conversation.id, messages);
      if (isGroup(answered)) noteThreads(shown);
      // The Conversation's answer names every Subagent working in it: the page
      // records those Runs and the titles their parents gave them before any
      // live event can refer to one.
      seedBackground(answered.id, answered.background);
      const linked = message ? shown.find((known) => known.id === message) : undefined;
      const deepThread = thread ?? (linked ? (linked.thread_id ?? linked.id) : null);
      if (deepThread && isGroup(answered)) {
        const state = {
          ...(history.state ?? {}),
          chat: answered.id,
          nehaOverlay: { kind: "thread", thread: deepThread },
        };
        // The Group entry stays underneath the Thread on a phone, so one Back
        // closes the Thread and returns to the Group instead of the roster.
        if (isMobile()) history.pushState(state, "");
        else history.replaceState(state, "");
      }
      if (questions) adoptQuestions(questions);
      updateChat({
        ...(isGroup(answered) ? { activeGroup: answered } : { activeChat: answered }),
        messages: shown,
        approvals: !isGroup(answered)
          ? mergeApprovals(
              approvals.filter((card): card is Approval => !isAudienceApproval(card)),
              chatState.approvals,
            )
          : [],
        activeBot: bot?.bot ?? null,
        // A BotShow answer that started before an ephemeral Computer notice is
        // older than that notice. Leave the snapshot empty until calibration
        // rereads it rather than committing the stale answer.
        activeComputer: computerChanged ? null : (bot?.computer ?? null),
      });
      rememberApprovalSeqs(
        setChatState,
        approvals.filter((card): card is Approval => !isAudienceApproval(card)),
      );
      if (computerChanged) void refreshOpenComputers();
      applyApprovalEvents();
      applyRequestEvents();
      if (isGroup(answered)) {
        setChatState((draft) => {
          draft.groupApprovals[answered.id] = mergeGroupApprovals(
            approvals,
            draft.groupApprovals[answered.id] ?? [],
          );
          const listed = draft.groups.find((known) => known.id === answered.id);
          draft.groups = listed
            ? draft.groups.map((known) => (known.id === answered.id ? answered : known))
            : [...draft.groups, answered];
        });
      }
      if (vault) {
        adoptChatCredentials(setChatState, vault.requests);
        applyRequestEvents();
      }
      // The Cards are mounted now. A focus a link or notification named was set
      // before this Chat's reads answered, so ask for it again while the Cards
      // are here: a Card that was not in the stream at the first ask still
      // takes the focus the notification promised.
      if (focus) {
        setFocus(null);
        setFocus(focus);
      }
      if (message) {
        setFocusMessage(null);
        setFocusMessage(message);
      }
      // The Space's word about why this Chat waits for its screen, when it
      // names a Run and a wait: the page renders the Card from the record and
      // answers it against that Run. A Chat that no longer waits forgets one.
      if (
        !isGroup(answered) &&
        answered.active_run !== null &&
        !isSubagentRun(answered.active_run)
      ) {
        noteRun(answered.active_run, answered.id);
        setWait(setChatState, answered.active_run, answered.waiting ?? null);
      } else if (isGroup(answered)) {
        for (const summary of answered.active_runs) {
          noteRun(summary.run, answered.id, summary.bot);
          holdChatRun(
            answered.id,
            summary.run,
            summary.status === "waiting"
              ? "waiting"
              : summary.status === "queued"
                ? "queued"
                : "running",
          );
        }
      }
      mergeFiles(setChatState, files);
      try {
        const restored =
          !isGroup(answered) && answered.bot_usable === false
            ? true
            : await restoreRun(answered, shown, generation);
        if (!restored && isCurrentChat(conversation, generation)) {
          // The Space named another Run while the first answer was in flight.
          // Read the current projection instead of revealing a stream whose
          // Activity was cleared or still belongs to the superseded Run.
          const current = activeConversation();
          if (current) await refreshActive(current, generation);
          await settleCurrentRun(generation);
        }
      } finally {
        if (isCurrentChat(conversation, generation)) {
          // The Run card can arrive after the Message read. Publish the stream
          // only when that first layout is complete, so its one landing does
          // not need a second correction when the card appears.
          updateChat({ conversationLoaded: true });
        }
      }
    } catch (reason) {
      if (isCurrentChat(conversation, generation)) {
        updateChat({ conversationLoaded: true });
        updateShell({ error: reason });
      }
    }
  }

  function selectChat(chat: Chat, focus?: string | null, message?: string | null) {
    return selectConversation(chat, focus, message);
  }

  function selectGroup(group: Group, focus?: string | null, message?: string | null) {
    setView("chats");
    remember({
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
    });
    return selectConversation(group, focus, message);
  }

  async function restoreRun(chat: Conversation, messages: Message[], generation: number) {
    // The Run the Chat works on, in the Space's words. The page never guesses
    // which Run is the newest: a Chat that waits follows the Run that waits,
    // even when a later Run already works.
    const named = isGroup(chat)
      ? ownGroupRun(chatState, chat, messages, () => account()?.id, isBackgroundRun)
      : chat.active_run;
    // A Chat the Space names no Run for keeps the state it was given: a failed
    // Chat stays failed. The Run the page reads there is history, and it only
    // fills that Chat's card. A Space that names no Run at all, an older one,
    // leaves the page to the newest request in the record.
    const run =
      named ??
      (!isGroup(chat) && named === null
        ? historyRun(
            messages,
            chat.status === "failed",
            () => account()?.id,
            () => chatState.activeGroup !== null,
          )
        : !isGroup(chat)
          ? newestRequestRun(
              messages,
              () => account()?.id,
              () => chatState.activeGroup !== null,
            )
          : null);
    if (!run || !isCurrentChat(chat, generation)) return true;
    // Only a Run the Space named may write the Chat's state back.
    const holds = named !== null;
    // The page expects the Run it is about to read, so an answer about a Run
    // the Space no longer names is dropped: a Run the page only reads for its
    // history still fills its card, and a late answer about a Run the page
    // moved on from does not.
    expectRun(run);
    const sent = followVersion;
    const read = readRun(`${generation}:${sent}:${run}`, run, "restore");
    if (!read) return false;
    const { promise, planRead } = read;
    let supersede!: () => void;
    const changed = new Promise<"superseded">((resolve) => {
      supersede = () => resolve("superseded");
    });
    const listener = () => supersede();
    runChangeListeners.add(listener);
    try {
      const answer = await Promise.race([
        promise.then((view) => ({ kind: "view" as const, view })),
        changed.then(() => ({ kind: "superseded" as const })),
      ]);
      if (answer.kind === "superseded") return false;
      const view = answer.view;
      if (!isCurrentChat(chat, generation)) return false;
      // The page moved on to another Run while the answer was on its way.
      if (followVersion !== sent) return false;
      if (expectedRun !== run) return false;
      if (followed && followed.run !== run) return false;
      if (view.quiet) {
        quietRuns.add(run);
        if (expectedRun === run) expectRun(null);
        forgetPlan(run);
        return true;
      }
      if (holds) applyRunView(view, planRead);
      else restoreActivity(view, view.status === "failed" ? (view.error ?? null) : null, planRead);
      // A Run that answered is over: the Chat reads the record again for the
      // reply and the Files it produced.
      if (!isUnfinished(view.status)) await refreshActive(chat, generation);
      return true;
    } catch {
      // A Run that is already gone leaves the recorded Messages in place.
      return true;
    } finally {
      runChangeListeners.delete(listener);
    }
  }

  async function reconcileRun(chat: Conversation, messages: Message[], generation: number) {
    if (!isCurrentChat(chat, generation)) return;
    // The followed Run owns the Conversation. A Chat that follows none takes
    // the Run the Space names for it; a Group only reads the viewer's own Runs.
    const named = isGroup(chat)
      ? ownGroupRun(chatState, chat, messages, () => account()?.id, isBackgroundRun)
      : chat.active_run;
    const run =
      followed?.run ??
      (isGroup(chat)
        ? named
        : named === null
          ? null
          : (named ??
            newestRequestRun(
              messages,
              () => account()?.id,
              () => chatState.activeGroup !== null,
            )));
    if (!run || settledRuns.has(run)) return;
    // The page expects the Run it is about to read.
    expectRun(run);
    const sent = followVersion;
    const read = readRun(`${generation}:${sent}:${run}`, run, "reconcile");
    if (!read) return;
    const { promise, planRead } = read;
    try {
      const view = await promise;
      if (!isCurrentChat(chat, generation)) return;
      // The page moved on to another Run while the answer was on its way.
      if (followVersion !== sent) return;
      if (expectedRun !== run) return;
      if (followed && followed.run !== run) return;
      applyRunView(view, planRead);
    } catch {
      // A late answer for a Chat the reader left must not touch the new one.
      if (!isCurrentChat(chat, generation)) return;
      if (isFollowing(run)) clearFollowed();
    }
  }

  async function refreshActive(chat: Conversation, generation: number) {
    if (!isCurrentChat(chat, generation)) return;
    try {
      let messages: Message[];
      let approvals: GroupApproval[];
      let files: FileSummary[] = [];
      let vault: VaultList | null = null;
      if (isGroup(chat)) {
        [messages, approvals, files, vault] = await Promise.all([
          commands.command("conversation_read", { conversation: chat.id }),
          commands.command("approval_list", { chat: chat.id }),
          commands.command("file_list", { chat: chat.id }),
          readChatVault(chat.id),
        ]);
      } else {
        [messages, files, approvals, vault] = await Promise.all([
          commands.command("chat_read", { chat: chat.id }),
          commands.command("file_list", { chat: chat.id }),
          commands.command("approval_list", { chat: chat.id }),
          readChatVault(chat.id),
        ]);
      }
      if (!isCurrentChat(chat, generation)) return;
      if (vault) {
        adoptChatCredentials(setChatState, vault.requests);
        applyRequestEvents();
      }
      const shown = withCards(chat.id, messages);
      if (isGroup(chat)) noteThreads(shown);
      // A refresh that answers with the same record must not remount its rows:
      // the rows keep their identity, and an open app's frame keeps its state.
      updateChat({
        messages: preserveMessages(chatState.messages, shown),
        approvals: !isGroup(chat)
          ? mergeApprovals(
              approvals.filter((card): card is Approval => !isAudienceApproval(card)),
              chatState.approvals,
            )
          : [],
      });
      rememberApprovalSeqs(
        setChatState,
        approvals.filter((card): card is Approval => !isAudienceApproval(card)),
      );
      if (isGroup(chat)) {
        setChatState((draft) => {
          draft.groupApprovals[chat.id] = mergeGroupApprovals(
            approvals,
            draft.groupApprovals[chat.id] ?? [],
          );
        });
      }
      mergeFiles(setChatState, files);
      const last = shown.at(-1);
      if (last) setPreview(setChatState, chat.id, previewOf(last));
      await reconcileRun(chat, shown, generation);
    } catch (reason) {
      if (isCurrentChat(chat, generation)) updateShell({ error: reason });
    }
  }

  // What a send left behind, so the composer knows whether to take its Message
  // back. A refusal, an upload that failed, and a reader who moved on before the
  // Message left are all definite: nothing was sent. A lost acknowledgement is
  // not, so the draft stays where the User left it.
  async function sendMessage(
    text: string,
    file: File | null,
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
  ): Promise<SendOutcome> {
    const chat = activeConversation();
    if (!chat || chatState.submitting) return "failed";
    if (!isGroup(chat) && !chatState.activeBot) return "failed";
    if (!text && !file) return "failed";
    const generation = runGeneration;
    const replyTo = route?.replyTo ?? null;
    const replied = replyTo ? chatState.messages.find((message) => message.id === replyTo) : null;
    const threadId =
      route?.thread ?? replied?.thread_id ?? replied?.id ?? (isGroup(chat) ? replyTo : null);
    // The open apps' latest state at the moment the reader sends. It is read
    // before the optimistic Message re-renders the stream, which may retire
    // a Card: its state belongs to this send, which the reader already made.
    // In a Group, each Thread is its own context boundary, so a new top-level
    // Thread carries none and a reply reads only its own Thread's open apps.
    const appContext = isGroup(chat)
      ? threadId
        ? appContextFor(appContextKey(chat.id, threadId))
        : []
      : appContextFor(appContextKey(chat.id));

    updateChat({ submitting: true });
    updateShell({ error: null });
    let uploaded: FileSummary | null = null;
    if (file) {
      uploaded = await upload(chat, file, generation);
      // The reader moved on before the Message left: the File the Space took
      // belongs to no Message, and nothing was sent, so the composer of the Chat
      // the reader left takes its text back.
      if (!isCurrentChat(chat, generation)) return "failed";
      if (!uploaded) {
        updateChat({ submitting: false });
        return "failed";
      }
      const saved = uploaded;
      setChatState((draft) => {
        draft.files[saved.id] = saved;
      });
    }

    const optimistic: Message = {
      id: `optimistic-${Date.now()}`,
      chat: chat.id,
      author: { kind: "user", id: account()?.id ?? "" },
      acting: null,
      text,
      at: new Date().toISOString(),
      seq: "optimistic",
      run: null,
      runs: [],
      mentions: route?.mentions ?? [],
      all_bots: route?.allBots === true,
      reply_to: replyTo,
      ...(threadId ? { thread_id: threadId } : {}),
      file: uploaded?.id ?? null,
    };
    setChatState((draft) => {
      draft.messages.push(optimistic);
    });
    setPreview(setChatState, chat.id, previewOf(optimistic));
    try {
      const result = await commands.command("message_send", {
        chat: chat.id,
        text,
        ...(uploaded ? { file: uploaded.id } : {}),
        ...(route?.mentions && route.mentions.length > 0 ? { mentions: route.mentions } : {}),
        ...(route?.allBots ? { all_bots: true } : {}),
        ...(route?.replyTo ? { reply_to: route.replyTo } : {}),
        ...(inFlightMode ? { in_flight_mode: inFlightMode } : {}),
        ...(appContext.length > 0 ? { app_context: appContext } : {}),
      });
      // The Space accepted the Message and named every Run it queued or
      // resumed. A queued target carries its place; a resumed Run continues.
      if (!isCurrentChat(chat, generation)) return "sent";
      onSent?.(result.message);
      for (const target of result.targets) {
        // A receipt can arrive after the Run's end. That Run must not come back
        // into the active projection, and a projected step must not regress.
        if (settledRuns.has(target.run)) continue;
        noteRun(target.run, chat.id, target.bot);
        if (isGroup(chat)) runThreads.set(target.run, threadId ?? result.message);
        // A steered Message joined a Run that was already working; it starts
        // no Run, so the follow state the Run already has stays as it is.
        if (target.kind !== "queued") continue;
        const position = target.position;
        seedRun(setChatState, chat.id, target.run, "queued");
        if (isFollowing(target.run)) {
          advanceRun(target.run, "queued", position);
        } else if (!followed || (!isGroup(chat) && result.targets.length === 1)) {
          const projected = chatState.runs[chat.id]?.active[target.run];
          followRun(target.run, projected ?? "queued", position);
        }
      }
      queueRefresh();
    } catch (reason) {
      // The Space refused the Message, so nothing was sent and the composer
      // takes its text back — in the Chat the reader is in, or the one they left
      // for, whose draft the page still holds. A lost acknowledgement is not a
      // refusal: the command may have reached the Space, so the draft stays where
      // the User left it, and the refresh is what tells them what happened.
      if (isCurrentChat(chat, generation)) {
        updateShell({ error: reason });
        await refreshActive(chat, generation);
      }
      return lostAcknowledgement(reason) ? "unknown" : "failed";
    } finally {
      if (isCurrentChat(chat, generation)) updateChat({ submitting: false });
    }

    return "sent";
  }

  // Whether a command's acknowledgement was lost rather than answered. The
  // transport states whether it knows the outcome: a command that never left the
  // client or that the Space refused is certain, while a command that was sent
  // and never answered may have been recorded all the same.
  function lostAcknowledgement(reason: unknown): boolean {
    return reason instanceof ProtocolError && !reason.certain;
  }

  // Uploads one File, or shows why that failed and resolves null.
  async function upload(
    chat: Conversation,
    file: File,
    generation: number,
  ): Promise<FileSummary | null> {
    const tooLarge = () => ({
      key: "error.fileTooLarge",
      params: { name: file.name, limit: MAX_FILE_LABEL },
    });
    if (file.size > MAX_FILE_BYTES) {
      updateShell({ error: tooLarge() });
      return null;
    }
    try {
      return await api.uploadFile(chat.id, file, file.name, mediaTypeFor(file));
    } catch (reason) {
      if (!isCurrentChat(chat, generation)) return null;
      updateShell({
        error:
          reason instanceof ApiError && reason.status === 413 ? tooLarge() : uploadFailure(reason),
      });
      return null;
    }
  }

  // Picks the default tool-capable enabled Model from a newly created Personal
  // Provider so a Member's private Primary Bot can be bound to it immediately.
  function pickPersonalDefaultModel(
    models: readonly {
      id: string;
      name: string;
      tools: boolean;
      status?: string | null;
      overrides?: { enabled?: boolean | null } | null;
    }[],
    preferredName?: string | null,
  ) {
    const usable = models.filter((model) => model.tools && model.overrides?.enabled !== false);
    if (preferredName) {
      const named = usable.find((model) => model.name === preferredName);
      if (named) return named;
    }
    return usable.find((model) => model.status !== "deprecated") ?? usable[0];
  }

  // After a Provider write, refresh the workspace lists. When the reader is
  // already inside a Chat (in-chat onboarding), update lists and activeBot in
  // place without reloading or flashing the mounted Conversation. Only select
  // a first Chat when no Conversation is open yet (fallback SetupPage).
  async function refreshWorkspaceAfterProviderWrite(): Promise<void> {
    const alreadyOpen = chatState.activeChat !== null || chatState.activeGroup !== null;
    await record().loadWorkspace(!alreadyOpen && !isMobile());
    const currentBot = chatState.activeBot;
    if (currentBot !== null) {
      const updated = chatState.bots.find((known) => known.id === currentBot.id);
      if (updated) updateChat({ activeBot: updated });
    }
  }

  // Reads the directory only when first run needs it. An unavailable catalog
  // leaves the custom endpoint form available instead of failing the workspace.
  async function loadVendors() {
    if (vendorsRead) return;
    vendorsRead = true;
    try {
      setVendors(await commands.command("catalog_list"));
    } catch {
      setVendors([]);
    }
  }

  async function connectVendor(
    input: ProviderConnectInput,
    options?: { assignBot?: string },
  ): Promise<boolean> {
    setProviderWriting(true);
    updateShell({ error: null });
    try {
      const result = await commands.command("provider_connect", vendorConnectArguments(input));
      if (options?.assignBot && input.personal) {
        const chosen = pickPersonalDefaultModel(
          result.models,
          input.defaultModel ?? result.default_model,
        );
        if (chosen) {
          await commands
            .command("bot_update", { bot: options.assignBot, model: chosen.id })
            .catch(() => {
              // Keep the newly created Personal Provider even if binding fails.
            });
        }
      }
      await refreshWorkspaceAfterProviderWrite();
      return true;
    } catch (reason) {
      updateShell({ error: providerWriteError(reason) });
      return false;
    } finally {
      setProviderWriting(false);
    }
  }

  async function connectProvider(
    input: CustomProviderInput,
    options?: { assignBot?: string },
  ): Promise<boolean> {
    setProviderWriting(true);
    updateShell({ error: null });
    try {
      const result = await commands.command("provider_add", customProviderArguments(input));
      if (options?.assignBot && input.personal) {
        const chosen = pickPersonalDefaultModel(
          result.models,
          input.defaultModel ?? result.default_model ?? input.model,
        );
        if (chosen) {
          await commands
            .command("bot_update", { bot: options.assignBot, model: chosen.id })
            .catch(() => {
              // Keep the newly created Personal Provider even if binding fails.
            });
        }
      }
      await refreshWorkspaceAfterProviderWrite();
      return true;
    } catch (reason) {
      updateShell({ error: providerWriteError(reason) });
      return false;
    } finally {
      setProviderWriting(false);
    }
  }

  // Creates a Bot, which answers with the Bot, its Computer, and the Chat the
  // Space opened between them, so the new Bot's Chat is the one that opens. The
  // create is the one step that cannot be taken twice: once the Space has
  // answered it the Bot is there, so everything after only reads, and a read
  // that fails is never a reason to make another one. It answers what the Space
  // said when it made no Bot, so the form that asked can say it in its own
  // words, and nothing when the Bot is there.
  async function createBot(
    name: string,
    computer?: string,
    picture?: BotPicture,
    instructions?: string,
  ): Promise<string | null> {
    // A Space with no Provider has no Model for a Bot to work with, so the
    // client makes none.
    if (providers().length === 0) return t("bots.new.noProvider");
    updateShell({ busy: true, error: null });
    let created: BotCreateResult;
    try {
      created = await commands.command("bot_create", {
        name,
        ...(computer === undefined ? {} : { computer }),
        ...(picture === undefined ? {} : { picture }),
        ...(instructions === undefined || instructions.trim() === "" ? {} : { instructions }),
      });
    } catch (reason) {
      // The Space never confirmed the Bot, so the form may ask again.
      const said =
        reason !== null &&
        typeof reason === "object" &&
        "code" in reason &&
        (reason as { code?: unknown }).code === "invalid_argument"
          ? t("bots.new.invalid")
          : messageFor(reason);
      updateShell({ busy: false, error: said });
      return said;
    }
    // The answer names the Chat by identity: the Space had not projected it
    // yet, so all the page holds of it is its name, and the Bot's own answer —
    // read when the Chat opens — and the events the create appended are what
    // project it.
    const opened = created.chat as Chat;
    seedChats([opened]);
    // The Bot is there from here on, and the create's own answer carries it and
    // its Chat, so the page reads them from the answer rather than from the
    // lists: a list that cannot be read leaves the Bot on the screen.
    const createdBot: Bot = {
      ...created.bot,
      read_grants: created.bot.read_grants ?? [],
      // The create answer predates the map: its top-level access is the entry
      // for the Bot's home Computer, the only one it may use until granted others.
      computer_access: {
        [created.bot.computer]: {
          full_access: created.bot.full_access,
          grants: created.bot.grants,
          read_grants: created.bot.read_grants ?? [],
        },
      },
      created: new Date().toISOString(),
      skills: [],
      mcps: [],
    };
    updateChat({
      bots: orderBots([...chatState.bots, createdBot]),
      chats: [...chatState.chats, opened].sort((left, right) => left.id.localeCompare(right.id)),
    });
    updateShell({ busy: false });
    await loadPreviews([opened]);
    // The Chat the Space opened with the Bot is the one that opens, the way the
    // first run's own create leaves the User in it, from wherever the create was
    // asked for.
    setView("chats");
    // Opening that Chat is a step of its own the way choosing it is, so the
    // phone's history records the screen it lands on: a reload after a create
    // stays in the new Bot's Chat, and Back returns to the list it was made
    // from rather than to an entry that still names that list.
    remember({
      chat: opened.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
    });
    await selectChat(opened);
    return null;
  }

  async function createGroup(
    name: string,
    users: string[],
    bots: string[],
    isPublic: boolean,
  ): Promise<string | null> {
    updateShell({ error: null });
    try {
      const created = await commands.command("group_create", {
        name,
        users,
        bots,
        public: isPublic,
      });
      const group = await commands.command("group_show", { group: created.group });
      seedGroups([group]);
      updateChat({
        groups: [...chatState.groups.filter((known) => known.id !== group.id), group].sort(
          (left, right) => left.id.localeCompare(right.id),
        ),
      });
      await selectGroup(group);
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function changeGroupGrant(
    group: Group,
    principal: GroupPrincipal,
    role: GroupRole | null,
  ): Promise<string | null> {
    updateShell({ error: null });
    const losesAllAccess =
      role === null &&
      principal.kind === "user" &&
      principal.id === account()?.id &&
      group.everyone === undefined;
    try {
      if (role === null) {
        await commands.command("group_grant_revoke", { group: group.id, principal });
      } else {
        await commands.command("group_grant_set", { group: group.id, principal, role });
      }
      let shown: Group;
      try {
        shown = await commands.command("group_show", { group: group.id });
      } catch (reason) {
        if (losesAllAccess) {
          forgetGroup(group.id);
          if (chatState.activeGroup?.id === group.id) backToList();
          return null;
        }
        throw reason;
      }
      updateChat({
        groups: chatState.groups.map((known) => (known.id === shown.id ? shown : known)),
        ...(chatState.activeGroup?.id === shown.id ? { activeGroup: shown } : {}),
      });
      seedGroups([shown]);
      if (
        principal.kind === "user" &&
        principal.id === account()?.id &&
        !shown.members.some(
          (known) => known.member.kind === "user" && known.member.id === principal.id,
        ) &&
        shown.everyone === undefined
      ) {
        forgetGroup(shown.id);
        if (chatState.activeGroup?.id === shown.id) backToList();
      }
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function changeGroupSubscription(
    group: Group,
    bot: string,
    subscription: "mentions" | "new_threads",
  ): Promise<string | null> {
    updateShell({ error: null });
    try {
      await commands.command("group_bot_subscribe", { group: group.id, bot, subscription });
      const shown = await commands.command("group_show", { group: group.id });
      seedGroups([shown]);
      updateChat({
        groups: chatState.groups.map((known) => (known.id === shown.id ? shown : known)),
        ...(chatState.activeGroup?.id === shown.id ? { activeGroup: shown } : {}),
      });
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function changeGroupMember(
    group: Group,
    member: Group["members"][number]["member"],
    add: boolean,
  ): Promise<string | null> {
    updateShell({ error: null });
    try {
      await commands.command(add ? "group_member_add" : "group_member_remove", {
        group: group.id,
        member,
      });
      const shown = await commands.command("group_show", { group: group.id });
      seedGroups([shown]);
      updateChat({
        groups: chatState.groups.map((known) => (known.id === shown.id ? shown : known)),
        ...(chatState.activeGroup?.id === shown.id ? { activeGroup: shown } : {}),
      });
      if (!add && member.kind === "user" && member.id === account()?.id) {
        forgetGroup(shown.id);
        if (chatState.activeGroup?.id === shown.id) backToList();
      }
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function leaveGroup(group: Group): Promise<string | null> {
    updateShell({ error: null });
    try {
      await commands.command("group_leave", { group: group.id });
      forgetGroup(group.id);
      if (chatState.activeGroup?.id === group.id) backToList();
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function deleteGroup(group: Group): Promise<string | null> {
    updateShell({ error: null });
    try {
      await commands.command("group_delete", { group: group.id });
      forgetGroup(group.id);
      if (chatState.activeGroup?.id === group.id) backToList();
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  function retireActiveChat() {
    // The deleted Bot's Chat stops being readable even when another shell
    // surface stays open. This retires the Conversation without changing the
    // shell view or counting as the reader's navigation.
    paneHandoff.handOffChat(null);
    runGeneration += 1;
    followed = null;
    reset();
    if (chatState.activeChat) forgetLiveChat(chatState.activeChat.id);
    updateChat({
      activeChat: null,
      activeGroup: null,
      messages: [],
      files: {},
      approvals: [],
      credentials: [],
      activeBot: null,
      activeComputer: null,
      submitting: false,
      queue: null,
      deciding: null,
      answering: null,
    });
  }

  function backToList() {
    // Leaving to the list is a switch too: the Chat's apps close before its view
    // leaves, exactly as when another Chat takes the screen.
    navigationGeneration += 1;
    retireActiveChat();
    updateShell({ error: null });
  }

  // The screen the User is on, as one history entry.
  function closeChat() {
    if (isMobile() && screenOf(history.state).chat !== null) {
      history.back();
      return;
    }
    backToList();
  }

  // Reads the Bot and Chat lists again, so a rename, move, or sharing change
  // shows in the roster and in the Chat already open.
  async function refreshBots(options: { retireMissing?: boolean } = {}): Promise<boolean> {
    try {
      const [botRead, chatRead] = await Promise.allSettled([
        commands.command("bot_list"),
        commands.command("chat_list"),
      ]);
      if (botRead.status === "rejected") return false;
      const bots = botRead.value;
      const chats = chatRead.status === "fulfilled" ? chatRead.value : null;
      const listed = orderBots(bots);
      const page = chatState.pageBot;
      const refreshedPage =
        page === null ? null : (listed.find((bot) => bot.id === page.id) ?? page);
      // The open Chat reads its Bot from activeBot, which this read also keeps
      // current: another client's Model change, or this client's own write,
      // must reach the composer rather than waiting for a reload.
      const active = chatState.activeBot;
      const refreshedActive =
        active === null ? null : (listed.find((bot) => bot.id === active.id) ?? active);
      updateChat({
        bots: listed,
        ...(refreshedActive === active ? {} : { activeBot: refreshedActive }),
        ...(refreshedPage === page ? {} : { pageBot: refreshedPage }),
      });
      setBotsGeneration((count) => count + 1);
      const reading = chatState.activeChat;
      const refreshedReading = chats === null ? undefined : publishChatList(chats);
      if (refreshedReading?.bot_usable === false) {
        if (reading !== null && pageBotId() === reading.bot) {
          setView("chats");
          closeBotPage();
        }
      } else if (
        reading !== null &&
        refreshedReading !== undefined &&
        chatState.activeBot === null
      ) {
        await restoreActiveBot(refreshedReading);
      }
      if (
        reading !== null &&
        chats !== null &&
        refreshedReading === undefined &&
        !bots.some((bot) => bot.id === reading.bot) &&
        options.retireMissing !== false
      ) {
        // The Bot and its Chat both left the record, so no retained row remains.
        setScreenOpen(false);
        backToList();
      }
      // Another client may have moved the Bot whose Chat is open: the Chat's
      // Computer follows the Bot, so its screen panel ends instead of showing
      // the desktop the Bot left. The panel closes on the Computer's id, so a
      // Computer this page has not read yet still ends the old watch.
      const open = chatState.activeChat?.bot ?? null;
      const moved = open === null ? null : (bots.find((bot) => bot.id === open) ?? null);
      if (moved !== null && moved.computer !== chatState.activeComputer?.id) {
        setScreenOpen(false);
        const computer = chatState.computers.find((known) => known.id === moved.computer) ?? null;
        if (computer !== null) updateChat({ activeComputer: computer });
      }
      return true;
    } catch {
      // A failed read keeps the list the page already shows.
      return false;
    }
  }

  // A deleted Bot leaves no details or private Chat. Its Group Messages stay;
  // the refreshed Group projection carries the name tombstone that renders them.
  let deletedBotCleanup: { bot: string; promise: Promise<void> } | null = null;
  const deletedBotLandings = new Map<string, Promise<void>>();
  const landedDeletedBots = new Set<string>();
  async function cleanupBotDeleted(bot: string): Promise<void> {
    if (deletedBotCleanup?.bot === bot) return deletedBotCleanup.promise;
    const promise = (async () => {
      const chats = chatState.chats.filter((chat) => chat.bot === bot).map((chat) => chat.id);
      updateChat({
        bots: chatState.bots.filter((known) => known.id !== bot),
        chats: chatState.chats.filter((chat) => chat.bot !== bot),
        ...(chatState.activeBot?.id === bot ? { activeBot: null, activeComputer: null } : {}),
      });
      setChatState((draft) => {
        for (const id of chats) {
          delete draft.previews[id];
          delete draft.unread[id];
          delete draft.drafts[id];
          delete draft.draftEdits[id];
        }
        for (const [id, approval] of Object.entries(draft.pending)) {
          if (approval.bot === bot) delete draft.pending[id];
        }
        for (const [conversation, cards] of Object.entries(draft.groupApprovals)) {
          draft.groupApprovals[conversation] = cards.filter(
            (card) => card.bot !== bot || !isWaitingApproval(card),
          );
        }
      });
      if (pageBotId() === bot || chatState.pageBot?.id === bot) {
        closeBotPage();
      }
      if (chatState.activeChat?.bot === bot) {
        setScreenOpen(false);
        retireActiveChat();
      }
      // Pages authored by the Bot are gone. Every open Card and viewer re-reads
      // through its access-checked route and settles on the private/closed state.
      setPageEvents((count) => count + 1);
      // Open standalone Boards refresh to pick up the deleted-Bot tombstone
      // even when the Bot's Board Grant had already been revoked earlier.
      setBoardEvents((count) => count + 1);
      // A surviving page may still be reading its Bot. Start its guarded reload
      // now so an older answer cannot publish a stale Primary flag after the list.
      const opened = pageBotId() ?? chatState.pageBot?.id ?? null;
      const reloadedPage =
        opened === null || opened === bot ? Promise.resolve() : botPage.reloadPageBot(opened);
      await Promise.all([refreshBots({ retireMissing: false }), refreshGroups(), reloadedPage]);
    })();
    deletedBotCleanup = { bot, promise };
    try {
      await promise;
    } finally {
      if (deletedBotCleanup?.promise === promise) deletedBotCleanup = null;
    }
  }

  async function landBotDeleted(bot: string): Promise<void> {
    if (landedDeletedBots.has(bot)) return;
    const landed = deletedBotLandings.get(bot);
    if (landed) return landed;
    const promise = (async () => {
      setView("chats");
      if (isMobile()) {
        backToList();
        return;
      }
      const next = chatState.bots.find((known) => known.primary === true) ?? chatState.bots[0];
      if (next) await openBotChat(next);
      else backToList();
    })();
    deletedBotLandings.set(bot, promise);
    try {
      await promise;
      landedDeletedBots.add(bot);
    } finally {
      if (deletedBotLandings.get(bot) === promise) deletedBotLandings.delete(bot);
    }
  }

  async function applyBotDeleted(bot: string, confirmed = false): Promise<void> {
    const chatOpen = chatState.activeChat?.bot === bot;
    const panelOpen = pageBotId() === bot || chatState.pageBot?.id === bot;
    const navigation = navigationGeneration;
    await cleanupBotDeleted(bot);
    const chatsVisible = view() === "chats" && !settingsOpen() && !searchOpen();
    if (
      confirmed ||
      ((chatOpen || panelOpen) && navigation === navigationGeneration && chatsVisible)
    ) {
      await landBotDeleted(bot);
    }
  }

  // Edit is a Chat request, never a form in the panel. The draft names the
  // Standing Work by its display name so the Bot can find it without an id.
  async function editStandingWork(
    work: StandingWorkView,
    field: "schedule" | "prompt",
  ): Promise<void> {
    const bot = chatState.pageBot;
    if (!bot) return;
    const text = t(field === "prompt" ? "bot.standing.edit.prompt" : "bot.standing.edit.schedule", {
      name: work.name,
    });
    await openBotChat(bot, {
      leaveSettingsTo: (chat) => setDraft(setChatState, chat.id, text, true),
    });
    queueMicrotask(() =>
      document
        .querySelector<HTMLTextAreaElement>(".chat-pane:not(.chat-pane--retiring) .composer__input")
        ?.focus(),
    );
  }

  // Opens one Bot's page through main's Bot page boundary. Standing Work is a
  // separate tab with its own read generation, so each opening starts it empty
  // and rejects answers from the Bot page the User left.
  async function selectPageBot(bot: Bot) {
    standingWork.reset();
    await botPage.selectPageBot(bot);
  }

  function renameBot(name: string) {
    return botPage.updateBot({ name });
  }

  async function saveBotInstructions(text: string): Promise<boolean> {
    const trimmed = text.trim();
    return botPage.updateBot(
      trimmed === "" ? { clear_instructions: true } : { instructions: trimmed },
    );
  }

  async function saveBotPicture(picture: BotPicture): Promise<boolean> {
    return botPage.updateBot({ picture }, { surfaceError: false });
  }

  async function deleteBot(bot: string): Promise<string | null> {
    const known =
      chatState.bots.find((candidate) => candidate.id === bot) ??
      (pageBotId() === bot ? chatState.pageBot : null) ??
      (chatState.activeBot?.id === bot ? chatState.activeBot : null);
    if (!known || known.owner !== account()?.id) return t("error.generic");
    updateShell({ error: null });
    try {
      await commands.command("bot_delete", { bot: known.id });
      await applyBotDeleted(known.id, true);
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function setResponseMode(mode: ResponseMode): Promise<boolean> {
    return botPage.updateBot({ response_mode: mode });
  }

  async function setManageBots(on: boolean): Promise<boolean> {
    return botPage.updateBot({ manage_bots: on });
  }

  // Sends only what changed: a Bot without its own Model or level follows the
  // Space's default, and an absent field leaves the Bot's own choice alone.
  // Going back to the default is a field of its own, because an absent Model or
  // level leaves the choice alone.
  async function saveBotModel(model: string | null, thinking: ThinkingLevel | null) {
    const patch: Record<string, unknown> = {};
    if (model !== (chatState.pageBot?.model ?? null)) {
      if (model === null) patch.reset_model = true;
      else patch.model = model;
    }
    if (thinking !== (chatState.pageBot?.thinking ?? null)) {
      if (thinking === null) patch.reset_thinking = true;
      else patch.thinking = thinking;
    }
    if (Object.keys(patch).length === 0) return true;
    return botPage.updateBot(patch);
  }

  async function grantFolder(path: string) {
    await botPage.updateBot({ grant_add: path });
  }

  async function dropGrant(path: string) {
    await botPage.updateBot({ grant_remove: path });
  }

  // A read-only grant lives in its own list: the shell mounts it read-only and
  // the file tools accept reads through it, never writes.
  async function grantReadFolder(path: string) {
    await botPage.updateBot({ read_grant_add: path });
  }

  async function dropReadGrant(path: string) {
    await botPage.updateBot({ read_grant_remove: path });
  }

  // Widening a Bot's access carries the owner's answer at the current consent
  // version; an older client cannot turn full access on without it.
  async function setFullAccess(on: boolean) {
    const consent = on
      ? { full_access: true, full_access_consent: FULL_ACCESS_CONSENT }
      : { full_access: false };
    await botPage.updateBot(consent);
  }

  async function resetWorkspace() {
    // The Bot on screen names its Computer, which is the one the reset clears.
    // Reading it from the page's own Bot keeps the reset on the Computer the
    // User asked about, whichever Bot they have opened since.
    const computer = chatState.pageBot?.computer;
    if (!computer) return;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.command("computer_reset", { computer });
      await refreshComputers();
      updateSettings({ managing: false });
    } catch (reason) {
      updateSettings({ manageError: reason, managing: false });
    }
  }

  let computersRefreshGeneration = 0;
  let computerViewGeneration = 0;

  // Reads the Computers this Space can use, which the Settings surface lists and
  // a Bot page moves between. The open Chat and Bot page keep their own view,
  // so replace those snapshots when the refreshed list contains them.
  async function refreshComputers() {
    const generation = ++computersRefreshGeneration;
    try {
      const computers = await deps.readComputers();
      if (generation !== computersRefreshGeneration || computers === null) return;
      const activeComputerId =
        chatState.activeComputer?.id ?? chatState.activeBot?.computer ?? null;
      const pageComputerId = chatState.pageComputer?.id ?? chatState.pageBot?.computer ?? null;
      updateChat({
        activeComputer:
          activeComputerId === null
            ? null
            : (computers.find((known) => known.id === activeComputerId) ??
              chatState.activeComputer),
        pageComputer:
          pageComputerId === null
            ? null
            : (computers.find((known) => known.id === pageComputerId) ?? chatState.pageComputer),
      });
    } catch {
      // A failed read keeps the Computers the page already shows.
    }
  }

  // A BotShow answer is the authorized path for a Computer another User owns,
  // which the personal Computers list never carries.
  async function refreshBotComputer(id: string) {
    const generation = ++computerViewGeneration;
    try {
      const shown = await commands.command("bot_show", { bot: id });
      if (generation !== computerViewGeneration || chatState.activeBot?.id !== id) return;
      updateChat({ activeBot: shown.bot, activeComputer: shown.computer });
    } catch {
      // A failed refresh leaves the last authorized view in place.
    }
  }

  // Refreshes the Settings list and every open Computer snapshot. Owned views
  // come from ComputerList; a Computer another User owns is absent from that
  // list, so its open Chat uses the authorized BotShow path. An open Bot page
  // always reloads through BotShow, which also retires any older page read.
  // The actions this page saw run on an SSH Computer, so their status is read
  // again when they settle.
  const sshActions = new Set<string>();

  // Whether the Chat on screen shows an SSH Computer, whose status only the
  // Computer list carries.
  function showsSshComputer(): boolean {
    const shown = [chatState.activeComputer, chatState.pageComputer];
    return shown.some((computer) => computer?.kind === "ssh");
  }

  async function refreshOpenComputers() {
    const refreshes = [refreshComputers()];
    if (chatState.activeBot && chatState.activeComputer?.owner !== account()?.id) {
      refreshes.push(refreshBotComputer(chatState.activeBot.id));
    }
    const opened = pageBotId();
    if (opened !== null) {
      // A page read that started before this refresh is older than the live
      // Computer projection, even when its BotShow answer arrives later.
      botPage.invalidateBotReads();
      refreshes.push(botPage.reloadPageBot(opened));
    }
    await Promise.all(refreshes);
  }

  // A resumed snapshot may have missed ephemeral Computer notices while the
  // browser was offline. Reread until no newer notice arrived during the read.
  async function refreshAfterResume() {
    let generation: number;
    do {
      generation = computerChangeGeneration;
      await refreshOpenComputers();
    } while (generation !== computerChangeGeneration);
  }

  // Ephemeral capability and permission notices carry no record event. Refresh
  // only when the notice names a Computer this page currently shows.
  async function refreshComputer(computer: string) {
    const active =
      chatState.activeComputer?.id === computer || chatState.activeBot?.computer === computer;
    const page =
      chatState.pageComputer?.id === computer || chatState.pageBot?.computer === computer;
    if (!active && !page && !chatState.computers.some((known) => known.id === computer)) return;
    await refreshOpenComputers();
  }

  // Clears a Hosted Computer's Workspace from the Computers list, which is
  // where an Admin finds one before they know which Bot works on it.
  // Creates a Hosted Computer from the Computers list. Its owner names it and
  // chooses whether it takes any of their Bots or a single one.
  // Makes an exclusive Hosted Computer shared, so another of its owner's Bots
  // may use it.
  // Adds a Local Computer whose machine printed a pairing code. The code is
  // entered on any signed-in client; the machine keeps polling until this
  // answer records its Computer.
  // Approves a terminal's device code, signing it in as this account.
  // Removes one Vault entry the reader owns. The value is never read: the entry
  // leaves the list and the Space discards what it sealed.
  // Changes the fields of one Vault entry the User owns. Only the fields the
  // User changed travel; the Space keeps the rest. The entry list is read again
  // so the row shows what the record holds.
  // Replaces one Vault entry's value. The value leaves with the command and is
  // never kept on this page, read back, or shown again.
  // Opens one Bot's details panel from its Chat header. The panel is a surface
  // of the main area, so closing it returns to the Chat whose name opened it.
  function openBotPanel(bot: Bot) {
    // The phone's history gets the panel as a step of its own, so its system
    // Back returns to the Chat the way the panel's own Back does.
    remember({
      chat: chatState.activeChat?.id ?? null,
      view: "bots",
      settings: false,
      search: false,
      section: null,
      bot: bot.id,
    });
    void selectPageBot(bot);
    setView("bots");
  }

  // Reads the catalog's vendors and its cache state, which is what the Settings
  // surface connects from and shows, and the People section's Users and pending
  // invitation.
  // Takes the Space's Users as the record lists them. The signed-in account
  // takes its own role from the same answer, because the Space Owner may have
  // changed it while this client was open.
  // Reads the People the Settings surface shows again, after the record says
  // they changed. A Member reads the Users list alone.
  // Reads the clients signed in as this User again. Every session command
  // changes the list, so it reads the list rather than guessing what it holds.
  // Reads the Providers and their Models again after a change to either.
  // Replaces the values a manual Model sends for its thinking levels. The
  // Space records the Provider's whole Model list again, so the client reads
  // the Providers and Models back rather than patching one row.
  // A People command the Space refuses says what the reader can do instead. The
  // generic permission line does not tell a former Owner why a role change
  // failed, or a stale Member which role an invitation needs.
  // Makes an invitation and answers it once, so its panel can show the link and
  // its QR code. The Space keeps only a hash of the secret afterwards.
  // Changes another User's role. The answer carries the Users in their new
  // order, so the list moves with the Space's word.
  // Gives the Space to another User. The outgoing Owner becomes an Admin, so
  // the answer's Users also move the signed-in account's own role.
  // Ends one of the account's other sessions, then reads the list again.
  // Leaves every session of this account signed out. The Space's sign-out route
  // ends them and clears the cookie. A Space that already ended this session
  // answers 401, which still signs the page out; a Space that cannot be reached
  // leaves the page signed in and says why, instead of pretending it is out.
  const {
    attentionEntries,
    busyChat,
    canStop,
    chatProgress,
    chatStates,
    chatStatus,
    groupProgress,
    groupStates,
    groupWaitingOn,
    shownActivities,
    shownActivity,
    waitingBots,
    waitingOf,
    waitingRunOf,
  } = createChatSelectors({
    account,
    activeConversation,
    activeId,
    activity,
    chatState,
    followed: () => followed,
    groupActivities,
    isSubagentRun,
    plans,
    runChatOf: (run) => runChats.get(run),
    runBotOf: (run) => runBots.get(run) ?? null,
    workingPredecessor,
  });

  // The shell's handles on the runtime: a sign-out resets what the page follows,
  // a Bot page closes its read generation, and the app's cleanup stops the
  // timers the runtime owns.
  function resetSession(): void {
    record().resetSession();
    pendingUnknownUnread.clear();
    clearAttentionRefresh();
    attentionUnsupported = false;
    setProviderWriting(false);
    notifications.reset();
    presence.stop();
    mutesLoaded = false;
    invalidateBotReads();
    sessionGeneration += 1;
    runGeneration += 1;
    vaultRequest += 1;
    vaultRequestRevisions.clear();
    vaultRequestsRevision = 0;
    takeoverRevisions.clear();
    takeoverRevision = 0;
    followed = null;
    expectedRun = null;
    followVersion = 0;
    runReads.clear();
    runChangeListeners.clear();
    vendorsRead = false;
    setVendors([]);
  }

  function invalidateBotReads(): void {
    botPage.invalidateBotReads();
    standingWork.invalidate();
  }

  function closeBotPage(): void {
    botPage.closeBotPage();
    standingWork.reset();
  }

  function dispose(): void {
    presence.stop();
    vaultRequest += 1;
    vaultRequestRevisions.clear();
    vaultRequestsRevision = 0;
    runReads.clear();
    runChangeListeners.clear();
    commands.onConnectionChange = null;
    commands.onComputerChanged = null;
    computersRefreshGeneration += 1;
    computerViewGeneration += 1;
    if (refreshTimer !== null) {
      window.clearTimeout(refreshTimer);
      refreshTimer = null;
    }
    clearAttentionRefresh();
    paneHandoff.dispose();
  }

  // The port the app model's record feed consumes: this page's event fold and
  // the reads calibration and the workspace load publish through. The shell
  // creates the feed with this object after this runtime exists.
  const recordHooks = {
    commands,
    updateShell,
    updateChat,
    applyRecordEvent: handleRecordEvent,
    applyMutedEvent: (event: RecordEvent) => notifications.applyEvent(event),
    calibrate,
    refreshAfterResume,
    loadMutes: notifications.loadMutes,
    startPresence: () => presence.start(),
    setStandingSupported: (supported: boolean) => {
      setChatState((draft) => {
        draft.standing.supported = supported;
      });
    },
    markMutesLoaded: () => {
      mutesLoaded = true;
    },
    orderBots,
    seedChats,
    seedGroups,
    activeConversation,
    activeId,
    isMobile,
    remember,
    selectConversation,
    loadPreviews,
  };

  return {
    activity,
    addRule: botPage.addRule,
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
    connectVendor,
    connectProvider,
    createBot,
    deleteBot,
    createGroup,
    changeGroupGrant,
    changeGroupSubscription,
    changeGroupMember,
    deleteGroup,
    decideApproval,
    decideQuestion,
    decideTakeover,
    cancelTakeover,
    declineCredential,
    dispose,
    dropGrant,
    dropReadGrant,
    editStandingWork,
    beginInitialOpen,
    finishChatRetire: paneHandoff.finishChatRetire,
    finishInitialOpen,
    focus,
    focusMessage,
    grantFolder,
    grantCredential,
    grantReadFolder,
    groupProgress,
    groupStates,
    groupWaitingOn,
    handleRecordEvent: (event: RecordEvent) => record().handleRecordEvent(event),
    invalidateBotReads,
    loadVendors,
    providerWriting,
    recordHooks,
    setWorkspaceReadyHandler: (handler: () => Promise<void>) =>
      record().setWorkspaceReadyHandler(handler),
    shouldRestoreScreen: () => record().shouldRestoreScreen(),
    leavingChat: paneHandoff.leavingChat,
    loadWorkspace: (selectTarget?: boolean) => record().loadWorkspace(selectTarget),
    loadStandingHistory: standingWork.loadHistory,
    loadStandingWork: standingWork.load,
    previewStandingWork: standingWork.preview,
    loadMutes: notifications.loadMutes,
    moveBotTo: botPage.moveBotTo,
    notificationBusy: notifications.busy,
    notificationMuted: notifications.muted,
    setNotificationMuted: notifications.setMuted,
    openBotChat,
    openBotPanel,
    pageBotId,
    pageEvents,
    vaultEvents,
    fileEvents,
    panes: paneHandoff.panes,
    botsGeneration,
    refreshBots,
    refreshComputers,
    refreshVault,
    saveMemory: botPage.saveMemory,
    removeMemory: botPage.removeMemory,
    removeRule: botPage.removeRule,
    removeStandingWork: standingWork.remove,
    renameBot,
    saveBotInstructions,
    saveBotPicture,
    resetSession,
    resetWorkspace,
    saveBotModel,
    saveCredential,
    runStandingWork: standingWork.run,
    setManageBots,
    screenOpen,
    selectChat,
    selectGroup,
    selectPageBot,
    sendMessage,
    leaveGroup,
    setFocus,
    setFocusMessage,
    setFullAccess,
    setPageBotId: botPage.setPageBotId,
    setPrimaryBot: botPage.setPrimaryBot,
    setResponseMode,
    setStandingPaused: standingWork.setPaused,
    setScreenOpen,
    setTakeoverClaim,
    subagentShow: (subagent: string) => readSubagent(commands, subagent),
    subagentStop: (subagent: string) => stopSubagent(commands, subagent),
    subagentList: (chat: string) => listSubagents(commands, chat),
    shownActivity,
    shownActivities,
    startFollowing: () => record().startFollowing(),
    stopRun,
    stoppedActivity,
    takeoverClaim,
    takeoverIntent,
    clearTakeoverIntent,
    updateBotAccess: botPage.updateBotAccess,
    vendors,
    waitingBots,
    waitingOf,
    waitingRunOf,
  };
}

// What one Chat page reads and writes: the shell hands this runtime to the page
// surface, and the surface exposes it in page terms.
export type ChatRuntime = ReturnType<typeof createChatRuntime>;
