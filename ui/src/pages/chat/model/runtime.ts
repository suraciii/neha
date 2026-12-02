import type { Accessor, Setter, StoreSetter } from "solid-js";
import { createEffect, createMemo, createSignal, onCleanup, untrack } from "solid-js";
import type {
  Account,
  Approval,
  AttentionEntry,
  Bot,
  BotAccess,
  BotCreateResult,
  BotPicture,
  BotResult,
  Card,
  CatalogVendor,
  Chat,
  ChatOpenResult,
  ChatStatus,
  Computer,
  Conversation,
  Decision,
  FileSummary,
  Group,
  GroupApproval,
  McpServer,
  MemoryList,
  Message,
  MessageRoute,
  Model,
  NotificationList,
  PlanEntry,
  PlanProgress,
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
  RunStopResult,
  RunView,
  RunWait,
  SendOutcome,
  SendResult,
  Skill,
  TakeoverDecision,
  ThinkingLevel,
  ToolAction,
  User,
  VaultDeclineResult,
  VaultEntry,
  VaultList,
  VaultRequest,
  VaultSubmitResult,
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
import { messageFor } from "@/shared/lib/errors";
import { readCursor, saveCursor } from "@/shared/lib/session";
import {
  approvalAudience,
  approvalConversation,
  approvalRequested,
  byGroupApproval,
  isAudienceApproval,
  isWaitingApproval,
  mergeApprovals,
  mergeGroupApprovals,
} from "./approvals";
import { attentionId } from "./attention";
import { readCard } from "./cards";
import { isRequestAnswered, vaultRequested } from "./credentials";
import { preserveMessages, previewOf, readHandoff } from "./messages";
import { createNotificationMutes } from "./notifications";
import { isPageEvent } from "./pages";
import { emptyMemories } from "./panels";
import type { ChatPane, FrozenChat } from "./panes";
import { CHAT_HANDOFF_MS } from "./panes";
import { createPresenceReporter } from "./presence";
import {
  applyQuestionEvent,
  mergeQuestions,
  type QuestionEvent,
  questionDecision,
  questionRequested,
} from "./questions";
import { LIVE_CARD_LIMIT, LIVE_CHAT_LIMIT, LIVE_MESSAGE_LIMIT, liveRetained } from "./reads";
import type { RunOutcome, RunStep } from "./runs";
import {
  actionOf,
  actionStatusOf,
  ended,
  failActivity,
  outcomeFrom,
  outcomeOf,
  planEntriesOf,
  planProgress,
  rank,
  stepOf,
  stopActivity,
  toolOf,
} from "./runs";
import type { ChatState } from "./store";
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
  rememberAttention,
  rememberRequest,
  seedRun,
  setPreview,
  setWait,
  showApproval,
  showCredential,
  showQuestion,
} from "./store";
import { uploadFailure } from "./uploads";

// The answer a full-access switch carries: the version of the risk the owner
// agreed to. A client that names an older one cannot widen a Bot's access.
const FULL_ACCESS_CONSENT = 1;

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
export type ChatView = "chats" | "bots" | "integrations" | "skills";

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

// What the shell hands the runtime.
export interface ChatRuntimeDeps {
  account: Accessor<Account | null>;
  adoptVaultEntries: (entries: VaultEntry[]) => void;
  chatState: ChatState;
  commands: Commands;
  errorText: Accessor<string | null>;
  isMobile: Accessor<boolean>;
  providers: Accessor<Provider[]>;
  remember: (screen: ChatRouteScreen, force?: boolean) => void;
  screenOf: (written: unknown) => WrittenScreen;
  setChatState: StoreSetter<ChatState>;
  setLibraryEvents: Setter<number>;
  setPeopleEvents: Setter<number>;
  setProviderEvents: Setter<number>;
  setComputerEvents: Setter<number>;
  setView: (view: ChatView) => void;
  settingsOpen: Accessor<boolean>;
  searchOpen: Accessor<boolean>;
  updateChat: (patch: Partial<ChatState>) => void;
  updateSettings: (patch: { managing?: boolean; manageError?: unknown }) => void;
  updateShell: (patch: {
    busy?: boolean;
    error?: unknown;
    models?: Model[];
    providers?: Provider[];
  }) => void;
  view: Accessor<ChatView>;
}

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
    setView,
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

  // A Conversation is leased only while its Chat is the surface the User reads.
  // Settings, Search, libraries, and Bot details cover it; an active desktop
  // still reports activity, but names no Conversation so waiting pushes resume.
  const readsConversation = (chat: string) =>
    !settingsOpen() && !searchOpen() && view() === "chats" && activeId() === chat;
  const visibleConversation = (): string | null => {
    const id = activeId();
    return id !== null && readsConversation(id) ? id : null;
  };

  const notifications = createNotificationMutes({
    commands,
    account,
    listMutes: () => commands.command<NotificationList>("notification_list"),
  });
  const presence = createPresenceReporter({ commands, activeId: visibleConversation });
  let mutesLoaded = false;
  commands.onConnectionChange = (connected) => {
    presence.connectionChanged(connected);
    if (connected && mutesLoaded) void notifications.loadMutes();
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
  let vendorsRead = false;
  const [pageBotId, setPageBotId] = createSignal<string | null>(null);
  // How many Page changes the record reported. A Page Card and an open Page
  // viewer re-read the Page they show when this moves, so another client's
  // save, rename, sharing change, or deletion reaches them without polling.
  const [pageEvents, setPageEvents] = createSignal(0);
  // How many Files the record reported. A Bot's Library re-reads when this
  // moves, so a File the Bot delivers while the Library is open appears
  // without polling; the open Chat keeps refreshing as it always did.
  const [fileEvents, setFileEvents] = createSignal(0);
  // Which opening of a Bot page the User is on. A write that lands after they
  // opened another Bot belongs to the page they left, so every answer checks
  // this before it writes: the User may have moved on while it was on its way.
  // It counts openings rather than naming a Bot, so opening the same Bot again
  // drops what the first opening asked for. Nothing renders from it, so it is a
  // plain count rather than a signal.
  let pageGen = 0;
  // The newest memory read a Bot page asked for, and the newest answer it has
  // shown. Reads overlap — the page-opening read beside an event's read, or a
  // write's read beside either — and the record answers them in any order, so a
  // read a later one replaced is dropped: it speaks about an older record.
  let memoryReads = 0;
  let memoryShown = 0;
  // A memory change may be newer than the answer the page holds. A read that
  // starts after the change clears this; a read already on its way sees it set
  // again and asks once more.
  let memoryStale = false;
  // A memory read is on its way, so a change waits for it and lets it read once
  // more when it lands rather than racing it with a second read.
  let memoryReading = false;
  // The Card the User asked to see, an approval or a credential request, so its
  // Chat scrolls to it and gives it focus.
  const [focus, setFocus] = createSignal<string | null>(null);
  // The Bot's screen, open beside the Messages of the Chat on screen.
  const [screenOpen, setScreenOpen] = createSignal(false);
  // The User accepted a takeover request: the panel claims the screen once its
  // picture is live, and the page forgets the request once it holds it.
  const [takeoverClaim, setTakeoverClaim] = createSignal(false);
  // A screen belongs to one Bot on one Computer: another Chat, or the same Chat
  // moved to another Computer, closes the panel rather than showing a desktop
  // the Bot no longer works on.
  createEffect(
    () => `${activeId() ?? ""}/${chatState.activeComputer?.id ?? ""}`,
    () => {
      setScreenOpen(false);
      setTakeoverClaim(false);
    },
  );
  // The Message a notification named, in the Chat it opened.
  const [focusMessage, setFocusMessage] = createSignal<string | null>(null);
  let runGeneration = 0;
  let following = false;
  let refreshTimer: number | null = null;
  let refreshAgain = false;
  let calibrating = false;
  let calibrateAgain = false;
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
    { seq: string; answer?: "saved" | "declined"; expired?: boolean }
  >();
  // The Chat each Run this page heard about works in, from the events that name
  // both. A Run's end names no Chat, so the page remembers it here.
  const runChats = new Map<string, string>();
  // The Bot behind each Run, so a Group's parallel activity rows resolve their
  // own identity instead of borrowing one Group Bot.
  const runBots = new Map<string, string>();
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
  // The events that landed while a calibration read was in flight, so they can
  // be replayed over the answer the read gives.
  let calibrateEvents: RecordEvent[] | null = null;
  // The followed Run's tool activity, while it has any.
  const [activity, setActivity] = createSignal<RunActivity | null>(null);
  // A Group can work on several Runs at once. The followed Run still owns Stop
  // and the composer's redirect, while every Run keeps its own activity row.
  const [groupActivities, setGroupActivities] = createSignal<Record<string, RunActivity>>({});
  // Updates one Run without making it the followed Run. Group members may see
  // several Bots work at once; only the Acting User's followed Run is stoppable.
  function updateGroupActivity(
    run: string,
    update: (current: RunActivity | null) => RunActivity | null,
  ) {
    const group = chatState.activeGroup;
    if (!group || runChats.get(run) !== group.id) return;
    setGroupActivities((current) => {
      const next = update(current[run] ?? null);
      const changed = { ...current };
      if (next) changed[run] = next;
      else delete changed[run];
      return changed;
    });
  }
  // The stopped Run's quiet row, when the Chat on screen has one. It outlives
  // the follow: the end it shows is the only trace the stream keeps of the
  // work, and a new Run may take the live row beside it.
  const [stoppedActivity, setStoppedActivity] = createSignal<RunActivity | null>(null);
  // The newest plan the record named for each Run, by Run. A plan belongs to one
  // Run and a Chat's row shows how much of its plan is done, so the page keeps
  // it for every Run it hears about, not only the one it follows.
  const [plans, setPlans] = createSignal<Record<string, PlanEntry[]>>({});

  // The ChatViews the page renders: the Chat on screen, and the one it just left
  // while its apps answer the host's teardown request. Entries are kept by
  // identity, so a view that stays mounted is never remounted — a remount would
  // replace every app's frame and lose the document that must answer.
  const [panes, setPanes] = createSignal<ChatPane[]>([]);
  // What the Chat the reader left showed, while its apps close. The page never
  // reads its own state through this: it is only what the leaving view renders.
  const [leavingChat, setLeavingChat] = createSignal<{ id: string; frozen: FrozenChat } | null>(
    null,
  );
  // The bounded wait for a leaving view whose apps never answer.
  let handoffTimer: number | null = null;

  // The values the Chat on screen shows now, kept for its view once the reader
  // leaves. The fields are replaced by the page, never mutated, so the view sees
  // exactly what it showed a moment ago.
  function leavingValues(): FrozenChat {
    return {
      bot: chatState.activeBot,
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

  // Stops the bounded wait and forgets the view that was leaving.
  function endHandoff() {
    if (handoffTimer !== null) {
      window.clearTimeout(handoffTimer);
      handoffTimer = null;
    }
    setLeavingChat(null);
  }

  // The view of a Chat that left has nothing more to wait for: its apps all
  // answered, or the bounded wait ended. Only now may the view — and its frames
  // — leave.
  function dropChatPane(id: string) {
    endHandoff();
    setPanes((current) => current.filter((pane) => pane.id !== id));
  }

  // The page rendered for a leaving Chat stops waiting once its last app closed.
  // It runs from the view's effect phase, so it reads the current leaving view
  // rather than tracking it.
  function finishChatRetire(id: string) {
    const leaving = untrack(leavingChat);
    if (leaving === null || leaving.id !== id) return;
    dropChatPane(id);
  }

  // Starts the bounded wait: a document that never answers the host's teardown
  // request must not hold the view forever.
  function armHandoff(id: string) {
    if (handoffTimer !== null) window.clearTimeout(handoffTimer);
    handoffTimer = window.setTimeout(() => {
      handoffTimer = null;
      setLeavingChat(null);
      setPanes((current) => current.filter((pane) => pane.id !== id));
    }, CHAT_HANDOFF_MS);
  }

  // The reader moved to another Chat, or back to the list. The view of the Chat
  // they left stays mounted — hidden — while its apps answer the host's teardown
  // request: a frame removed before its document answers is gone for good. A
  // Chat with no app card has nothing to keep, so the switch is immediate.
  function handOffChat(next: string | null) {
    const known = panes();
    const current = chatState.activeChat;
    const currentId = activeId();
    if (currentId !== null && currentId === next) {
      // Re-opening the Conversation already on screen changes no view.
      if (!known.some((pane) => pane.id === next)) setPanes([...known, { id: next }]);
      return;
    }
    const frozen = current !== null && hasApp(chatState.messages) ? leavingValues() : null;
    const target = next === null ? undefined : known.find((pane) => pane.id === next);
    const left = currentId === null ? undefined : known.find((pane) => pane.id === currentId);
    const stale = leavingChat();
    const nextPanes: ChatPane[] = [];
    for (const pane of known) {
      if (pane === target) {
        // The reader came back to a Chat that had not finished leaving: it takes
        // the screen again, in the place it already held.
        nextPanes.push(pane);
        continue;
      }
      if (pane === left) {
        if (frozen !== null) nextPanes.push(pane);
        continue;
      }
      // Only the Chat the reader just left keeps a view: one already leaving is
      // dropped, so the page never stacks transitions.
      if (stale !== null && pane.id === stale.id) continue;
      nextPanes.push(pane);
    }
    if (next !== null && !nextPanes.some((pane) => pane.id === next)) {
      nextPanes.push({ id: next });
    }
    setPanes(nextPanes);
    if (frozen !== null && left !== undefined) {
      setLeavingChat({ id: left.id, frozen });
      armHandoff(left.id);
    } else {
      endHandoff();
    }
  }

  function noteRun(run: string, chat: string, bot?: string | null) {
    if (!runChats.has(run)) runChats.set(run, chat);
    if (bot) runBots.set(run, bot);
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
    const runs = new Set([
      ...Object.keys(chatState.runs[group]?.active ?? {}),
      ...[...runChats].filter(([, conversation]) => conversation === group).map(([run]) => run),
    ]);
    setGroupActivities((current) => {
      const next = { ...current };
      for (const run of runs) delete next[run];
      return next;
    });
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
    });
    for (const run of runs) {
      runChats.delete(run);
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

  // The Run moved to a new step, so the card counts the newest one.
  function noteStep(run: string, step: number) {
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      return { ...current, step: Math.max(current.step, step) };
    });
    updateGroupActivity(run, (current) =>
      current ? { ...current, step: Math.max(current.step, step) } : current,
    );
  }

  // The plan the page knows for one Run, when it knows one.
  function planOf(run: string): PlanEntry[] {
    return plans()[run] ?? [];
  }

  // The Run replaced its plan. The record writes the whole list, so the newest
  // word replaces what the page held; an empty list is a plan the Bot cleared.
  function notePlan(run: string, entries: PlanEntry[]) {
    planWords[run] = (planWords[run] ?? 0) + 1;
    setPlans((current) => (current[run] === entries ? current : { ...current, [run]: entries }));
    // The card shows the plan of the Run the page follows.
    setActivity((current) =>
      current && current.run === run ? { ...current, plan: entries } : current,
    );
    updateGroupActivity(run, (current) => (current ? { ...current, plan: entries } : current));
  }

  // How many plan words the record gave one Run, and the newest read the page
  // sent about it. A read's answer adopts its plan only when no newer word and
  // no newer read landed while it was on its way, so a list the record already
  // replaced never comes back.
  const planWords: Record<string, number> = {};
  const planReads: Record<string, number> = {};

  // Marks the start of one read about a Run's plan.
  function beginPlanRead(run: string): PlanRead {
    const read = (planReads[run] ?? 0) + 1;
    planReads[run] = read;
    return { run, read, word: planWords[run] ?? 0 };
  }

  // Takes a read's plan unless a newer word or read has landed since the read
  // was sent.
  function applyPlanRead(entries: PlanEntry[], sent: PlanRead) {
    if (planReads[sent.run] !== sent.read) return;
    if ((planWords[sent.run] ?? 0) !== sent.word) return;
    setPlans((current) => ({ ...current, [sent.run]: entries }));
  }

  // A Run that ended takes its plan with it, so the map holds only Runs the page
  // can still show.
  function forgetPlan(run: string) {
    delete planWords[run];
    delete planReads[run];
    setPlans((current) => {
      if (!(run in current)) return current;
      const next = { ...current };
      delete next[run];
      return next;
    });
  }

  // The Run asked a tool to do something.
  function startAction(run: string, step: number, action: string, tool: string) {
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      if (known) return { ...current, step: Math.max(current.step, step) };
      return {
        ...current,
        step: Math.max(current.step, step),
        actions: [
          ...current.actions,
          { action, step, tool, status: "running", error: null, image: null },
        ],
      };
    });
    updateGroupActivity(run, (current) => {
      const known = current?.actions.find((entry) => entry.action === action);
      if (known) return current ? { ...current, step: Math.max(current.step, step) } : null;
      const base = current ?? {
        run,
        bot: runBots.get(run) ?? null,
        step: 0,
        actions: [],
        plan: planOf(run),
        files: [],
        error: null,
      };
      return {
        ...base,
        step: Math.max(base.step, step),
        actions: [
          ...base.actions,
          { action, step, tool, status: "running", error: null, image: null },
        ],
      };
    });
  }

  // The tool's action ended, one way or another. An action the page only heard
  // the end of still belongs to the card.
  function finishAction(
    run: string,
    step: number,
    action: string,
    status: ToolAction["status"],
    error: string | null,
    image: string | null,
  ) {
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      const done = {
        ...(known ?? { action, step, tool: "", status: "running", error: null, image: null }),
        status,
        error: status === "failed" ? error : null,
        image: image ?? known?.image ?? null,
      };
      const actions = known
        ? current.actions.map((entry) => (entry.action === action ? done : entry))
        : [...current.actions, done];
      return { ...current, step: Math.max(current.step, step), actions };
    });
    updateGroupActivity(run, (current) => {
      if (!current) return null;
      const known = current.actions.find((entry) => entry.action === action);
      const done = {
        ...(known ?? {
          action,
          step,
          tool: "",
          status: "running" as const,
          error: null,
          image: null,
        }),
        status,
        error: status === "failed" ? error : null,
        image: image ?? known?.image ?? null,
      };
      const actions = known
        ? current.actions.map((entry) => (entry.action === action ? done : entry))
        : [...current.actions, done];
      return { ...current, step: Math.max(current.step, step), actions };
    });
  }

  // The Run produced a File, so the card can show it beside the actions.
  function noteFile(run: string, id: string) {
    setActivity((current) => {
      if (!current || current.run !== run || current.files.includes(id)) return current;
      return { ...current, files: [...current.files, id] };
    });
  }

  // The Bot that owns the Chat a Run belongs to, when the page knows the Chat.
  function botOfChat(chat: string): string | null {
    if (chatState.activeChat?.id === chat && chatState.activeBot) return chatState.activeBot.id;
    return chatState.chats.find((known) => known.id === chat)?.bot ?? null;
  }

  // A Run that stood aside for a User's screen works again: the wait is over
  // and the Run holds its place in the Chat's projection while it works.
  function resumeScreenWait(run: string) {
    setWait(setChatState, run, null);
    const owner = runChats.get(run) ?? activeId();
    if (owner === null) return;
    if (isFollowing(run)) {
      resumeRun(run);
      return;
    }
    holdRun(setChatState, owner, run, "running");
  }

  // A Run the record shows working has no wait. A control release can land
  // between the Bot's yield check and the record of its wait, and the Space
  // resumes the Run without writing another wait event; the next word about
  // the Run settles what the page kept.
  function settleRacedWait(run: string) {
    if (chatState.waits[run] === undefined) return;
    setWait(setChatState, run, null);
    const owner = runChats.get(run) ?? null;
    if (owner === null) return;
    if (followed?.run === run && followed.step === "waiting") {
      resumeRun(run);
      return;
    }
    holdRun(setChatState, owner, run, "running");
  }

  // A Run the page heard about ended. The Chat keeps whatever else holds it:
  // a Run still waiting or working outranks one that ended.
  function endRun(chat: string | undefined, run: string, outcome: RunOutcome) {
    if (!chat) return;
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
    // A snapshot names one Run for a Chat. Now that it ended, the Space's word
    // is read once more before the page decides the Chat has nothing left. The
    // write above is staged, not committed, so the page reads the projection
    // with this Run already taken out of it.
    const held = Object.keys(chatState.runs[chat]?.active ?? {}).some((id) => id !== run);
    if (seeded.has(chat) && !held) {
      seeded.delete(chat);
      queueCalibrate();
    }
  }

  // The merged projection of the Runs the page heard about in one Chat, when it
  // has heard of any. A Run that waits for an approval outranks one that works,
  // and a Run that works outranks the latest one that ended.
  function projectRuns(chatId: string): ChatStatus | null {
    const runs = chatState.runs[chatId];
    if (!runs) return null;
    const active = Object.values(runs.active);
    if (active.includes("waiting")) return "waiting";
    if (active.length > 0) return "working";
    if (runs.last === "failed") return "failed";
    if (runs.last === "stopped" || runs.last === "succeeded") return "idle";
    return null;
  }

  // What a Chat is doing: the merged projection of its Runs, else the Space's
  // snapshot, else idle.
  function statusOf(chat: Chat | Group): ChatStatus {
    if (isGroup(chat)) return chat.status ?? "idle";
    return projectRuns(chat.id) ?? chat.status ?? "idle";
  }

  // Whether the Chat on screen still belongs to this piece of work.
  function isCurrentChat(chat: Conversation, generation: number): boolean {
    return generation === runGeneration && activeId() === chat.id;
  }

  // The newest User request in a Chat. A Bot reply names its Run too, so only a
  // User Message may start following a Run.
  function newestRequestRun(messages: Message[]): string | null {
    const requests = [...messages]
      .reverse()
      .filter(
        (message) =>
          message.author.kind === "user" &&
          (message.author.id === account()?.id || !chatState.activeGroup),
      );
    return (
      requests.find((message) => message.run)?.run ??
      requests.find((message) => (message.runs?.length ?? 0) > 0)?.runs?.[0] ??
      null
    );
  }

  // The Run a Chat's record points at when the Space names none. A Chat that
  // failed shows the Run that failed: the last reply in the record carries its
  // run, and a reply is the end of a Run — the one the User turned down, not
  // the newest request that happens to sit above it. A Chat whose record holds
  // no reply yet falls back to the request it shows no answer for, which is the
  // one a Chat that follows no Run failed on. A Chat whose every request was
  // answered has only the newest one to show.
  function historyRun(messages: Message[], failed: boolean): string | null {
    if (failed) {
      const ended = [...messages]
        .reverse()
        .find((message) => message.author.kind === "bot" && message.run);
      if (ended?.run) return ended.run;
    }
    const answered = new Set(
      messages
        .filter((message) => message.author.kind === "bot" && message.run)
        .map((message) => message.run),
    );
    for (const message of messages) {
      if (message.author.kind === "bot") for (const run of message.runs ?? []) answered.add(run);
    }
    const waiting = [...messages]
      .reverse()
      .find(
        (message) =>
          message.author.kind === "user" &&
          (message.author.id === account()?.id || !chatState.activeGroup) &&
          message.run &&
          !answered.has(message.run),
      );
    return waiting?.run ?? newestRequestRun(messages);
  }

  function isFollowing(run: string): boolean {
    return followed?.run === run;
  }

  // Follows one Run and shows the furthest state the page knows for it.
  function followRun(run: string, step: RunStep, position?: number) {
    if (settledRuns.has(run)) return;
    expectRun(run);
    followed = { run, step };
    setChatState((draft) => {
      draft.queue = step === "queued" ? { status: "queued", position } : null;
    });
    // The Chat works on this Run now, whatever else it holds.
    const chat = activeConversation();
    if (chat) holdRun(setChatState, chat.id, run, step);
    // A plan the page already heard about belongs to the card from its first
    // render, so reopening a Run on screen does not flash an empty plan.
    const plan = planOf(run);
    const initial: RunActivity = {
      run,
      bot: runBots.get(run) ?? null,
      step: 0,
      actions: [],
      plan,
      files: [],
      error: null,
    };
    setActivity((current) => (current?.run === run ? current : initial));
    updateGroupActivity(run, (current) => current ?? initial);
  }

  // Moves the followed Run forward: queued, then running, then waiting. An
  // answer older than the record cannot move it back, and a better place for
  // the same wait still shows.
  function advanceRun(run: string, step: RunStep, position?: number) {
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
    expectRun(named);
    followed = null;
    updateChat({ queue: null });
    setActivity(null);
  }

  // The record says this Run ended. Only the Run still followed may settle the
  // Chat: a late answer about an earlier Run must not drop a newer one.
  function finishFollowing(
    run: string,
    outcome: RunOutcome = { failed: false, stopped: false, error: null },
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
    updateChat({ queue: null });
    const current = activity();
    // A failed Run keeps one line in the stream, with its reason behind it; a
    // stopped Run keeps a quiet line that says so; a Run that answered leaves
    // its reply Message in place.
    if (outcome.failed) {
      setActivity(failActivity(current, run, outcome.error, plan));
      updateGroupActivity(run, (known) => failActivity(known, run, outcome.error, plan));
    } else if (outcome.stopped) {
      setStoppedActivity(stopActivity(current, run, plan));
      setActivity(null);
    } else {
      setActivity(null);
    }
  }

  function isUnfinished(status: RunView["status"]): status is RunStep {
    return status === "queued" || status === "running" || status === "waiting";
  }

  // Applies one record answer about the followed Run. The caller always asks
  // about that Run, so a finished answer settles the Chat.
  function applyRunView(view: RunView, sent?: PlanRead) {
    if (view.status === "queued") advanceRun(view.id, "queued", view.position);
    else if (view.status === "running") advanceRun(view.id, "running");
    else if (view.status === "waiting") advanceRun(view.id, "waiting");
    else finishFollowing(view.id, outcomeOf(view.status, view.error));
    // A reopened Chat shows what the Run already did: its recorded steps and
    // actions, which the events of a Run the page never saw cannot tell. A Run
    // that answered leaves its reply in the stream instead.
    if (view.status !== "succeeded")
      restoreActivity(view, view.status === "failed" ? (view.error ?? null) : null, sent);
  }

  // Puts the recorded steps, actions, and plan of one Run into its activity card.
  function restoreActivity(view: RunView, error: string | null = null, sent?: PlanRead) {
    const steps = view.steps ?? [];
    const actions = (view.actions ?? []).map((action) => ({
      action: action.id,
      step: action.step,
      tool: action.tool,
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
    if (steps.length === 0 && actions.length === 0 && !error && plan.length === 0 && !stopped) {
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
        stopped,
      };
    };
    if (stopped) setStoppedActivity(restore(null));
    else {
      setActivity(restore);
      updateGroupActivity(view.id, (current) => restore(current));
    }
  }

  async function startFollowing() {
    if (following) return;
    following = true;
    try {
      await commands.subscribe(
        {
          // A page that asked to continue reads the events it missed: the gap
          // is bounded, and the page was gone for it. A page that asked for no
          // cursor has nothing to catch up on, so it takes the Space's word
          // instead of reading the whole record.
          onSnapshot: (events, cursor, resumed) => {
            saveCursor(cursor);
            for (const event of events ?? []) {
              if (resumed) {
                saveCursor(event.seq);
                handleRecordEvent(event);
              } else if (event.kind === "neha.notification.muted") {
                notifications.applyEvent(event);
              }
            }
            queueCalibrate();
          },
          onEvent: (event) => {
            saveCursor(event.seq);
            handleRecordEvent(event);
          },
          onCursor: saveCursor,
          onError: (reason) => updateShell({ error: reason }),
        },
        { cursor: readCursor() },
      );
      presence.start();
      await notifications.loadMutes();
      mutesLoaded = true;
    } catch (reason) {
      following = false;
      updateShell({ error: reason });
    }
  }

  // Reads the Space's word again after a snapshot: what every Chat is doing,
  // and every approval and credential request that still waits. This calibrates
  // the whole attention list, not only the Chat on screen, because the events a
  // page missed can leave an answer waiting in any Chat.
  async function calibrate() {
    // The events that land while these reads run are replayed over the answer,
    // in order: the answer describes the record as it was when the reads were
    // sent, and the events since are the newer word about it.
    const during: RecordEvent[] = [];
    calibrateEvents = during;
    try {
      let chats: Chat[];
      try {
        chats = await commands.command<Chat[]>("chat_list");
      } catch {
        // A read that failed leaves the replayed events as the answer.
        return;
      }
      updateChat({ chats: [...chats].sort((left, right) => left.id.localeCompare(right.id)) });
      let groups: Group[] = [];
      try {
        groups = await commands.command<Group[]>("group_list");
        updateChat({ groups: [...groups].sort((left, right) => left.id.localeCompare(right.id)) });
      } catch {
        // A failed Group read leaves the live membership events as the answer.
      }
      let approvals: GroupApproval[];
      try {
        // One read names every approval that waits for this User, in every
        // Chat, so a late answer cannot bring an answered one back.
        approvals = await commands.command<GroupApproval[]>("approval_list", {});
      } catch {
        // Without the Space's word the page keeps what its events tell it.
        approvals = [];
        if (activeConversation()) await refreshActive(activeConversation()!, runGeneration);
        return;
      }
      const answerable = approvals.filter((card): card is Approval => !isAudienceApproval(card));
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
      for (const approval of approvals) {
        if (isAudienceApproval(approval)) {
          continue;
        }
        if (settledRuns.has(approval.run)) continue;
        noteRun(approval.run, approval.chat, approval.bot);
        seedRun(setChatState, approval.chat, approval.run, "waiting");
        seeded.add(approval.chat);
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
      // The Vault read names the entries the Settings section lists and the
      // credential requests that still wait. A failed read leaves the page to
      // its events, as a failed approvals read does.
      const vault = await readVault();
      if (vault) {
        for (const request of vault.requests) {
          if (settledRuns.has(request.run)) continue;
          noteRun(request.run, request.chat);
          seedRun(setChatState, request.chat, request.run, "waiting");
          seeded.add(request.chat);
        }
      }
      setChatState((draft) => {
        // The Space's answer is the authority: an approval it no longer lists
        // is answered, wherever the page last heard about it.
        for (const [id] of Object.entries(draft.pending)) {
          if (!answerable.some((known) => known.approval === id)) delete draft.pending[id];
        }
        for (const approval of answerable) draft.pending[approval.approval] = approval;
        for (const group of groups) {
          const listed = approvals.filter((card) => approvalConversation(card) === group.id);
          draft.groupApprovals[group.id] = mergeGroupApprovals(
            listed,
            draft.groupApprovals[group.id] ?? [],
          );
        }
      });
      applyApprovalEvents();
      if (vault) {
        adoptVault(vault);
        // The Space's answer is the authority: a request it no longer lists is
        // answered. What landed while the reads ran is replayed over it, so an
        // ask the page already showed stays shown.
        setChatState((draft) => {
          const waiting = new Set(vault.requests.map((request) => request.request));
          for (const [id] of Object.entries(draft.requests)) {
            if (!waiting.has(id)) delete draft.requests[id];
          }
        });
        applyRequestEvents();
      }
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
        if (isGroup(answered)) updateChat({ activeGroup: answered });
        else updateChat({ activeChat: answered });
        await refreshActive(answered, runGeneration);
      }
    } finally {
      const landed = [...during];
      if (calibrateEvents === during) calibrateEvents = null;
      // What landed while the reads ran is replayed over the answer, so an
      // answer the User has already given stays given.
      for (const event of landed) handleRecordEvent(event);
    }
  }

  // Coalesces the calibrations a burst of snapshot frames asks for: the page
  // takes the Space's word now, and once more after the last frame has landed.
  function queueCalibrate() {
    if (calibrating) {
      calibrateAgain = true;
      return;
    }
    calibrating = true;
    void calibrate().finally(() => {
      calibrating = false;
      if (calibrateAgain) {
        calibrateAgain = false;
        queueCalibrate();
      }
    });
  }

  async function refreshGroups() {
    try {
      const groups = await commands.command<Group[]>("group_list");
      const sorted = [...groups].sort((left, right) => left.id.localeCompare(right.id));
      const current = chatState.activeGroup;
      const refreshed = current ? sorted.find((group) => group.id === current.id) : undefined;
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
      const approvals = await commands.command<GroupApproval[]>("approval_list", { chat: group });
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

  // Membership events are authority events. The owner is implicit in created;
  // every later member names whether it is a User or a Bot and who added it.
  function applyGroupEvent(event: RecordEvent): boolean {
    const data = event.data;
    const id = typeof data.group === "string" ? data.group : null;
    if (!id) return false;
    if (event.kind === "neha.group.deleted") {
      forgetGroup(id);
      if (chatState.activeGroup?.id === id) backToList();
      return true;
    }
    if (event.kind === "neha.group.created") {
      const owner = typeof data.owner === "string" ? data.owner : null;
      const group: Group = {
        id,
        owner: owner ?? "",
        name: typeof data.name === "string" ? data.name : "",
        created: event.at,
        members: owner ? [{ member: { kind: "user", id: owner } }] : [],
        status: "idle",
        active_runs: [],
      };
      updateChat({ groups: [...chatState.groups.filter((known) => known.id !== id), group] });
      void refreshGroups();
      return true;
    }
    const current = chatState.groups.find((group) => group.id === id);
    if (!current) {
      void refreshGroups();
      return true;
    }
    const raw = data.member;
    const member =
      typeof raw === "object" && raw !== null ? (raw as { kind?: unknown; id?: unknown }) : null;
    if (
      !member ||
      (member.kind !== "user" && member.kind !== "bot") ||
      typeof member.id !== "string"
    )
      return true;
    const added = event.kind === "neha.group.member_added";
    const members = current.members.filter(
      (known) => !(known.member.kind === member.kind && known.member.id === member.id),
    );
    if (added) {
      members.push({
        member: { kind: member.kind, id: member.id },
        ...(member.kind === "bot" && typeof data.added_by === "string"
          ? { added_by: data.added_by }
          : {}),
      });
    }
    const group = { ...current, members };
    updateChat({
      groups: chatState.groups.map((known) => (known.id === id ? group : known)),
      ...(chatState.activeGroup?.id === id ? { activeGroup: group } : {}),
    });
    if (!added && member.kind === "user" && member.id === account()?.id) {
      forgetGroup(id);
      if (chatState.activeGroup?.id === id) backToList();
    }
    void refreshGroups();
    return true;
  }

  function showGroupApproval(card: GroupApproval) {
    const conversation = approvalConversation(card);
    setChatState((draft) => {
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

  function handleRecordEvent(event: RecordEvent) {
    // A calibration read in flight answers about the record as it was when the
    // read was sent, so what lands now is replayed over that answer later.
    calibrateEvents?.push(event);
    if (notifications.applyEvent(event)) return;
    const data = event.data ?? {};
    const chat = typeof data.chat === "string" ? data.chat : null;
    if (event.kind === "neha.group.state_changed") {
      if (typeof data.group === "string") {
        void refreshGroups();
        void refreshGroupApprovals(data.group);
        void refreshGroupQuestions(data.group);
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
      const run = typeof data.run === "string" ? data.run : null;
      const owner = chat ?? (run ? runChats.get(run) : null);
      if (owner && isGroupConversation(owner)) void refreshGroups();
    }
    if (
      event.kind === "neha.group.created" ||
      event.kind === "neha.group.member_added" ||
      event.kind === "neha.group.member_removed" ||
      event.kind === "neha.group.deleted"
    ) {
      applyGroupEvent(event);
      return;
    }
    if (
      event.kind === "neha.bot.created" ||
      event.kind === "neha.chat.created" ||
      event.kind === "neha.computer.created" ||
      event.kind === "neha.provider.added" ||
      event.kind === "neha.provider.removed"
    ) {
      void loadWorkspace();
      // A Computer another client paired or created is one the Settings
      // surface lists.
      if (event.kind === "neha.computer.created") {
        setComputerEvents((count) => count + 1);
        void refreshComputers();
      }
      return;
    }
    // A User joined, a role moved, or an Admin changed the Space's settings or
    // Desktop quotas: the People section reads the Users and the First Bot
    // setting again, the Computers section reads the quotas, and the signed-in
    // account takes its own role from the same answer.
    if (
      event.kind === "neha.user.joined" ||
      event.kind === "neha.user.updated" ||
      event.kind === "neha.user.transferred" ||
      event.kind === "neha.space.updated" ||
      event.kind === "neha.space.quotas_updated"
    ) {
      setPeopleEvents((count) => count + 1);
      return;
    }
    // Another Admin created or revoked a pending invitation: the People section
    // reads the list again, so a used or revoked link leaves the screen.
    if (event.kind === "neha.invitation.changed") {
      setPeopleEvents((count) => count + 1);
      return;
    }
    // Another client changed a Computer's sharing or name, or deleted it: the
    // Settings list and an open Bot's page both show it.
    if (
      event.kind === "neha.computer.updated" ||
      event.kind === "neha.computer.renamed" ||
      event.kind === "neha.computer.deleted"
    ) {
      setComputerEvents((count) => count + 1);
      void refreshComputers();
      const opened = pageBotId();
      if (opened) void reloadPageBot(opened);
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
      void refreshBots();
      const opened = pageBotId();
      if (opened) void reloadPageBot(opened);
      // A rename renames the Chat on screen too: its header names the Bot, so
      // it shows the new name without waiting for a read.
      const name = typeof data.name === "string" ? data.name : null;
      const bot = typeof data.bot === "string" ? data.bot : null;
      if (bot !== null && name !== null && chatState.activeBot?.id === bot) {
        updateChat({ activeBot: { ...chatState.activeBot, name } });
      }
      return;
    }
    if (event.kind === "neha.bot.deleted") {
      const bot = typeof data.bot === "string" ? data.bot : null;
      if (bot) void applyBotDeleted(bot);
      return;
    }
    if (event.kind === "neha.rule.added" || event.kind === "neha.rule.removed") {
      void refreshRules();
      return;
    }
    if (event.kind === "neha.memory.added" || event.kind === "neha.memory.removed") {
      // A memory event names its Bot only when it adds an entry; a removal
      // belongs to the Bot whose page is open, so any open page reads again. A
      // page that is still opening reads once more after its first answer,
      // because that answer may predate the event.
      const changed = typeof data.bot === "string" ? data.bot : null;
      const opened = pageBotId();
      if (opened === null || changed === null || changed === opened) {
        memoryStale = true;
        if (opened !== null) void refreshMemories();
      }
      return;
    }
    if (event.kind === "neha.provider.models_updated") {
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
    // A File arrived. The event still refreshes the open Chat below; the count
    // is what tells a Bot's Library that its Files changed.
    if (event.kind === "neha.file.added") setFileEvents((count) => count + 1);
    // An event that changed what a library holds or who may use it: the views
    // read the lists it touched again. Every other event leaves them alone.
    if (isLibraryEvent(event.kind)) setLibraryEvents((count) => count + 1);
    const run = typeof data.run === "string" ? data.run : null;
    if (event.kind === "neha.message.added" && chat) {
      const text = typeof data.text === "string" ? data.text : "";
      const carried = typeof data.file === "string" ? data.file : null;
      // A tool's Card arrives with the Message that carries it; keep it for the
      // read that follows, which may answer with the record as it was before.
      const card = readCard(data.card);
      // A silent RunFinished has no Message. If an older record still names an
      // empty reply, it must not create an empty row or an unread mark.
      if (text === "" && carried === null && card === null) return;
      const id = typeof data.message === "string" ? data.message : null;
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
            step: typeof data.step === "number" ? data.step : 0,
            index: typeof data.index === "number" ? data.index : 0,
            call: typeof data.call === "string" ? data.call : "",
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
      const runs = Array.isArray(data.runs)
        ? data.runs.filter((value): value is string => typeof value === "string")
        : run
          ? [run]
          : [];
      // Only the open Chat may keep a live copy: the page reads no other Chat,
      // so no read of it is on its way that could answer without this Message,
      // and a copy no read retires would hold memory forever. A Message or Card
      // the view already holds needs no copy either.
      const shown = chat === activeId();
      const known = shown ? chatState.messages.find((message) => message.id === id) : undefined;
      const handoff = readHandoff(data.handoff);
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
          mentions: Array.isArray(data.mentions)
            ? data.mentions.filter((value): value is string => typeof value === "string")
            : [],
          all_bots: data.all_bots === true,
          reply_to: typeof data.reply_to === "string" ? data.reply_to : null,
          ...(handoff ? { handoff } : {}),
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
        isFollowing(run)
      ) {
        noteFile(run, carried);
      }
      const groupMessage = chatState.groups.some((group) => group.id === chat);
      const ownMessage = event.author.kind === "user" && event.author.id === account()?.id;
      if ((groupMessage ? !ownMessage : event.author.kind === "bot") && !readsConversation(chat)) {
        markUnread(setChatState, chat);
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
      if (run && chat) {
        noteRun(run, chat, typeof data.bot === "string" ? data.bot : null);
        holdRun(setChatState, chat, run, "queued");
        // The command result may hold an older place than the record does.
        if (activeId() === chat && isFollowing(run)) void refreshRunPlace(run);
      }
      return;
    }
    if (event.kind === "neha.run.started") {
      if (!run || !chat) return;
      noteRun(run, chat, typeof data.bot === "string" ? data.bot : null);
      setWait(setChatState, run, null);
      holdRun(setChatState, chat, run, "running");
      if (activeId() !== chat) return;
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
        event.kind === "neha.run.planned" ||
        event.kind === "neha.action.started")
    ) {
      settleRacedWait(run);
    }
    if (
      event.kind === "neha.run.step" &&
      run &&
      (isFollowing(run) || (chatState.activeGroup !== null && runChats.get(run) === activeId()))
    ) {
      noteStep(run, typeof data.step === "number" ? data.step : 0);
    }
    if (event.kind === "neha.run.planned") {
      // The event names no Chat: the page keys the plan by Run, and a Chat's row
      // reads it from the Run that Chat works on.
      if (!run) return;
      const entries = planEntriesOf(data);
      if (!entries) return;
      notePlan(run, entries);
      return;
    }
    if (
      event.kind === "neha.action.started" &&
      run &&
      (isFollowing(run) || (chatState.activeGroup !== null && runChats.get(run) === activeId()))
    ) {
      startAction(run, stepOf(data), actionOf(data), toolOf(data));
    }
    if (
      event.kind === "neha.action.finished" &&
      run &&
      (isFollowing(run) || (chatState.activeGroup !== null && runChats.get(run) === activeId()))
    ) {
      const error = typeof data.error === "string" ? data.error : null;
      const image = typeof data.image === "string" ? data.image : null;
      finishAction(run, stepOf(data), actionOf(data), actionStatusOf(data.status), error, image);
    }
    if (event.kind === "neha.run.finished") {
      // RunFinished carries no Chat, so the page looks up the Chat it remembered
      // for the Run. Only the followed Run may settle the Chat on screen.
      if (!run) return;
      const outcome = outcomeFrom(data);
      if (isFollowing(run)) {
        finishFollowing(run, outcome);
        queueRefresh();
        return;
      }
      settledRuns.add(run);
      settleChat(runChats.get(run), run, outcome);
      // The Run's plan belongs to it and does not outlive it.
      forgetPlan(run);
      // A Run of this Bot ahead of ours may have ended and left a better place.
      if (followed?.step === "queued") void refreshRunPlace(followed.run);
      else if (run === newestRequestRun(chatState.messages)) queueRefresh();
      return;
    }
    if (event.kind === "neha.question.requested") {
      const question = questionRequested(event);
      if (!question) return;
      noteRun(question.run, question.chat, question.bot);
      holdRun(setChatState, question.chat, question.run, "waiting");
      showQuestion(setChatState, question);
      applyQuestionEvents();
      if (activeId() !== question.chat) return;
      if (isFollowing(question.run)) advanceRun(question.run, "waiting");
      else if (!followed) followRun(question.run, "waiting");
      return;
    }
    if (event.kind === "neha.question.decided") {
      const id = typeof data.question === "string" ? data.question : null;
      const decision = questionDecision(data.decision);
      if (!id || !decision || !run) return;
      questionEvents.set(id, { seq: event.seq, decision });
      recordQuestion(setChatState, id, decision, event.seq);
      applyQuestionEvents();
      if (isFollowing(run)) resumeRun(run);
      return;
    }
    if (event.kind === "neha.question.expired") {
      const id = typeof data.question === "string" ? data.question : null;
      if (!id || !run) return;
      questionEvents.set(id, { seq: event.seq, expired: true });
      expireQuestion(setChatState, id, event.seq);
      applyQuestionEvents();
      if (isFollowing(run)) resumeRun(run);
      return;
    }
    if (event.kind === "neha.approval.expired") {
      const id = typeof data.approval === "string" ? data.approval : null;
      if (!id) return;
      approvalEvents.set(id, { seq: event.seq, expired: true });
      expireApproval(setChatState, id, event.seq);
      applyApprovalEvents();
      forgetAttention(setChatState, id);
      if (isGroupConversation(chat ?? "")) void refreshGroups();
      return;
    }
    if (event.kind === "neha.credential.expired") {
      const id = typeof data.request === "string" ? data.request : null;
      if (!id) return;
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
        if (activeId() === audience.conversation) queueRefresh();
        return;
      }
      const approval = approvalRequested(event);
      if (!approval) return;
      noteRun(approval.run, approval.chat, approval.bot);
      holdRun(setChatState, approval.chat, approval.run, "waiting");
      // Every approval that waits is its own entry, wherever it runs.
      rememberAttention(setChatState, approval);
      if (isGroupConversation(approval.chat)) showGroupApproval(approval);
      applyApprovalEvents();
      if (activeId() !== approval.chat) return;
      if (!isGroupConversation(approval.chat)) showApproval(setChatState, approval);
      applyApprovalEvents();
      // The Run stops here until the User answers, and no longer holds a place.
      if (isFollowing(approval.run)) advanceRun(approval.run, "waiting");
      else if (!followed) followRun(approval.run, "waiting");
      else if (followed.step === "queued") void refreshRunPlace(followed.run);
    }
    if (event.kind === "neha.approval.decided") {
      const approval = typeof data.approval === "string" ? data.approval : null;
      const conversation = typeof data.conversation === "string" ? data.conversation : null;
      if (approval && typeof data.decided === "boolean") {
        approvalEvents.set(approval, { seq: event.seq, decided: data.decided });
        applyApprovalEvents();
      }
      if (approval && conversation && typeof data.decided === "boolean") {
        answerGroupApproval(approval, data.decided);
        void refreshGroups();
        if (activeId() === conversation) queueRefresh();
        return;
      }
      if (approval && run) applyDecision(approval, run, data.allow === true, event.seq);
      // A granted approval lets its Run work again, wherever it runs; a denied
      // one ends it. Either way the approval no longer waits for the User.
      if (run) {
        const owner = runChats.get(run);
        if (owner) {
          if (data.allow === true) holdRun(setChatState, owner, run, "running");
          else endRun(owner, run, { failed: true, stopped: false, error: null });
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
      resumeScreenWait(run);
      return;
    }
    // A Run stood aside for the User's screen, or its User answered the wait:
    // the page keeps the wait the record names and moves the Run's place with
    // it, so the Chat's mark and the takeover Card follow without a read.
    if (event.kind === "neha.run.waiting") {
      if (!run) return;
      // The wait names no Chat, so only a Run the page already places, or the
      // Run it follows, has a Chat to show the wait in.
      const owner = runChats.get(run) ?? (isFollowing(run) ? activeId() : null);
      if (owner === null) return;
      noteRun(run, owner);
      const reason =
        data.reason === "control" ? "control" : data.reason === "takeover" ? "takeover" : null;
      if (reason === null) return;
      if (data.answer === "not_now") {
        // The User declined: the Run continues without them.
        resumeScreenWait(run);
        return;
      }
      const text = typeof data.text === "string" ? data.text : null;
      const request = typeof data.request === "string" ? data.request : null;
      const answer = data.answer === "take_control" ? "take_control" : null;
      // A wait for control that an accepted takeover became carries its
      // answer; a takeover request stays shown until its claim succeeds.
      const wait: RunWait =
        reason === "control"
          ? { reason: "control", text: null, answer, request }
          : { reason: "takeover", text, answer, request };
      setWait(setChatState, run, wait);
      holdRun(setChatState, owner, run, "waiting");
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
      const action = typeof data.action === "string" ? data.action : "";
      const bot = typeof data.bot === "string" ? data.bot : null;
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
      noteRun(request.run, request.chat);
      holdRun(setChatState, request.chat, request.run, "waiting");
      // Every credential request that waits is its own entry, wherever it runs.
      rememberRequest(setChatState, request);
      applyRequestEvents();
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
      const request = typeof data.request === "string" ? data.request : null;
      if (request === null) {
        // An entry saved from the CLI answers no Card; the Settings list reads
        // the entry it added.
        void refreshVault();
        return;
      }
      requestEvents.set(request, { seq: event.seq, answer: "saved" });
      applyCredentialAnswer(request, "saved", null, event.seq);
      applyRequestEvents();
      void refreshVault();
      return;
    }
    if (event.kind === "neha.vault.declined") {
      const request = typeof data.request === "string" ? data.request : null;
      if (request === null) return;
      requestEvents.set(request, { seq: event.seq, answer: "declined" });
      applyCredentialAnswer(
        request,
        "declined",
        typeof data.run === "string" ? data.run : null,
        event.seq,
      );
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
      // A delivery is what the Settings row reports, so it refreshes the list
      // while the dialog is open; a closed dialog reads the list when it opens.
      if (settingsOpen()) void refreshVault();
      return;
    }
    if (chat && activeId() === chat) {
      queueRefresh();
    }
  }

  // A Run the page heard about ended: its Chat keeps whatever else holds it,
  // and the approvals it waited for no longer need attention.
  function settleChat(chat: string | undefined, run: string, outcome: RunOutcome) {
    if (!chat) return;
    endRun(chat, run, outcome);
    forgetRunAttention(setChatState, run);
    // A Chat on screen keeps a stopped Run's quiet row even when the page
    // follows the Run that replaced it: a redirect may answer before its
    // predecessor's end arrives, and the end is the only trace of the work.
    if (activeId() !== chat) return;
    if (outcome.stopped) {
      setStoppedActivity(stopActivity(activity(), run, planOf(run)));
      return;
    }
    // A failure stays in the header and as one line in the stream, but only
    // once nothing else holds the Chat: a sibling Run that still works
    // outranks the one that ended.
    if (!followed && outcome.failed && projectRuns(chat) === "failed") {
      setActivity((current) => failActivity(current, run, outcome.error, planOf(run)));
      updateGroupActivity(run, (current) => failActivity(current, run, outcome.error, planOf(run)));
    }
  }

  // Applies a decision the page heard about. A granted approval lets the Run
  // work again; a denied one is over for this page, and the record finishes it.
  function applyDecision(approval: string, run: string, allowed: boolean, seq?: string) {
    answerApproval(setChatState, approval, allowed, seq);
    answerGroupApproval(approval, allowed);
    if (!isFollowing(run)) return;
    if (allowed) resumeRun(run);
    else clearFollowed();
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
          if (event.seq < (card.seq ?? "")) return;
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
          if (event.seq < (card.seq ?? "")) return;
          if (event.answer) {
            card.saved = event.answer === "saved";
            card.declined = event.answer === "declined";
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
  async function decideApproval(approval: Approval, allow: boolean, lasting: boolean) {
    if (chatState.deciding) return;
    const generation = runGeneration;
    updateChat({ deciding: approval.approval });
    updateShell({ error: null });
    try {
      const decision = await commands.command<Decision>("approval_decide", {
        approval: approval.approval,
        allow,
        lasting: isGroupConversation(approval.chat) ? false : lasting,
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
      await commands.command<QuestionDecisionResult>("question_decide", {
        question: question.question,
        decision,
      });
    } catch (reason) {
      if (generation === runGeneration) updateShell({ error: reason });
    } finally {
      if (generation === runGeneration) updateChat({ decidingQuestion: null });
    }
  }

  // Stops the followed Run. The record ends the Run as cancelled and settles
  // the command that started it; a stop is never an approval answer, so it goes
  // through its own command.
  async function stopRun() {
    const run = followed?.run;
    if (!run || chatState.stopping) return;
    const step = followedStep();
    if (step !== "running" && step !== "waiting") return;
    const generation = runGeneration;
    updateChat({ stopping: true });
    updateShell({ error: null });
    try {
      await commands.command<RunStopResult>("run_stop", { run });
      if (generation !== runGeneration || settledRuns.has(run)) return;
      // The event that carries the end may land after this answer; settling the
      // Run here keeps the row visible either way.
      finishFollowing(run, { failed: false, stopped: true, error: null });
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
      return await commands.command<VaultList>("vault_list", {});
    } catch {
      return null;
    }
  }

  // Reads one Chat's credential request Cards, answered ones included, so a
  // verdict outlives the visit that gave it. A failed read answers null.
  async function readChatVault(chat: string): Promise<VaultList | null> {
    try {
      return await commands.command<VaultList>("vault_list", { chat });
    } catch {
      return null;
    }
  }

  // Every Question in one Conversation, including its recorded outcome. An old
  // Space has no such read, so its live Question events remain the only source.
  async function readQuestions(conversation: string): Promise<QuestionView[] | null> {
    try {
      return await commands.command<QuestionView[]>("question_list", { conversation });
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
    adoptVaultEntries(list.entries);
    setChatState((draft) => {
      for (const request of waiting) draft.requests[request.request] = { ...request };
    });
    applyRequestEvents();
  }

  // Reads the Vault again after the record says an entry or a request changed.
  async function refreshVault() {
    const list = await readVault();
    if (list) adoptVault(list);
  }

  // Applies an answer this page sent or heard about: the Card keeps the verdict,
  // the request stops waiting, and the Run it held either works again or ends.
  function applyCredentialAnswer(
    request: string,
    answer: "saved" | "declined",
    run?: string | null,
    seq?: string,
  ) {
    const known = chatState.requests[request];
    answeredRequests.add(request);
    setChatState((draft) => {
      delete draft.requests[request];
      const card = draft.credentials.find((candidate) => candidate.request === request);
      if (!card) return;
      card.saved = answer === "saved";
      card.declined = answer === "declined";
      if (seq) card.seq = seq;
    });
    const held = run ?? known?.run ?? null;
    if (!held) return;
    if (answer === "saved") {
      // The User answered, so the Run works again; the record writes the rest.
      if (isFollowing(held)) resumeRun(held);
      return;
    }
    // A declined request ends its Run, and the record writes the failure.
    const chat = runChats.get(held) ?? known?.chat;
    if (chat) endRun(chat, held, { failed: true, stopped: false, error: null });
    if (isFollowing(held)) clearFollowed();
  }

  // Answers one credential request with the value the User typed. The value
  // leaves with the command and is never kept on this page.
  async function saveCredential(request: VaultRequest, value: string) {
    if (chatState.answering) return;
    const generation = runGeneration;
    updateChat({ answering: request.request });
    updateShell({ error: null });
    try {
      const answer = await commands.command<VaultSubmitResult>("vault_submit", {
        request: request.request,
        value,
      });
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

  // Declines one credential request, so its Run ends.
  async function declineCredential(request: VaultRequest) {
    if (chatState.answering) return;
    const generation = runGeneration;
    updateChat({ answering: request.request });
    updateShell({ error: null });
    try {
      const answer = await commands.command<VaultDeclineResult>("vault_decline", {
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
  // sends one decision at a time, and each card takes its own outcome.
  async function allowAllApprovals(cards: Approval[]) {
    for (const approval of cards) await decideApproval(approval, true, false);
  }

  // Applies the state a takeover answer leaves. The answer may have been
  // stale, so the page reads the wait the Space returns instead of applying
  // the button the User pressed.
  function applyTakeoverState(run: string, decision: TakeoverDecision) {
    const waiting = decision.waiting ?? null;
    if (waiting === null) {
      // The request is over and the Run works again.
      resumeScreenWait(run);
      return;
    }
    setWait(setChatState, run, waiting);
    const owner = runChats.get(run) ?? chatState.activeChat?.id ?? null;
    if (owner !== null) holdRun(setChatState, owner, run, "waiting");
  }

  // Answers one takeover request. The answer names the request it answers, so
  // a delayed press cannot answer a later Card. Take control also opens the
  // Bot's screen and claims it once its picture is live, so the User can start
  // on it; the Run resumes when the screen is given back.
  async function decideTakeover(run: string, takeControl: boolean) {
    if (chatState.takeover) return;
    const request = chatState.waits[run]?.request ?? null;
    if (!request) {
      // A record written before a request had an identity cannot be answered
      // from this page; reloading the Chat reads a request it can name.
      updateShell({ error: new Error(t("chat.takeover.stale")) });
      return;
    }
    const generation = runGeneration;
    const chat = chatState.activeChat;
    updateChat({ takeover: run });
    updateShell({ error: null });
    try {
      const decision = await commands.command<TakeoverDecision>("takeover_decide", {
        run,
        request,
        take_control: takeControl,
      });
      if (generation !== runGeneration) return;
      applyTakeoverState(run, decision);
      // Claim the screen only for the answer the User pressed on a request
      // that is still taking control.
      if (takeControl && decision.status === "taking_control") {
        if (chat && chatState.activeChat?.id === chat.id) {
          setTakeoverClaim(true);
          setScreenOpen(true);
        }
      }
    } catch (reason) {
      if (generation === runGeneration) updateShell({ error: reason });
    } finally {
      if (generation === runGeneration) updateChat({ takeover: null });
    }
  }

  // Reads the place of the Run this page follows, once, from the record.
  async function refreshRunPlace(run: string) {
    if (!isFollowing(run) || settledRuns.has(run)) return;
    const generation = runGeneration;
    const sent = beginPlanRead(run);
    try {
      const view = await commands.command<RunView>("run_show", { run }, 10_000);
      if (generation !== runGeneration || !isFollowing(run)) return;
      applyRunView(view, sent);
      if (view.status !== "queued" && view.status !== "running") queueRefresh();
    } catch {
      // A Run that is gone leaves the finish event to settle the Chat.
    }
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
  async function loadWorkspace() {
    updateShell({ busy: true });
    updateShell({ error: null });
    try {
      const [providers, models, bots, chats, groups, users] = await Promise.all([
        commands.command<Provider[]>("provider_list"),
        commands.command<Model[]>("model_list"),
        commands.command<Bot[]>("bot_list"),
        commands.command<Chat[]>("chat_list"),
        commands.command<Group[]>("group_list"),
        // The Space's Users name the owner of a Bot this User does not own, so
        // the roster reads them with the Bots it lists.
        commands.command<User[]>("user_list"),
      ]);
      updateShell({ providers, models });
      updateChat({
        bots: [...bots].sort((left, right) => left.id.localeCompare(right.id)),
        chats: [...chats].sort((left, right) => left.id.localeCompare(right.id)),
        groups: [...groups].sort((left, right) => left.id.localeCompare(right.id)),
        users,
      });
      await loadPreviews([...chats, ...groups]);
      const query = new URLSearchParams(location.search);
      const requested = query.get("chat");
      const requestedApproval = query.get("approval");
      const requestedMessage = query.get("message");
      const requestedCredential = query.get("credential");
      const requestedQuestion = query.get("question");
      if (
        requested ||
        requestedApproval ||
        requestedMessage ||
        requestedCredential ||
        requestedQuestion
      ) {
        history.replaceState(history.state, "", `${location.pathname}${location.hash}`);
      }
      const active = activeConversation()
        ? [...chats, ...groups].find((chat) => chat.id === activeId())
        : undefined;
      // A refresh reads the Chat that is open again, and a wide window opens the
      // newest Chat. What a phone reloads into is its history entry's screen,
      // which enter() restores once the workspace is read, and a link that names
      // a Chat is the screen the User asked for.
      const target =
        active ??
        (requested ? [...chats, ...groups].find((chat) => chat.id === requested) : undefined) ??
        (!isMobile() ? chats[0] : undefined);
      // The Chat a link names is a step of its own the way choosing one is, so
      // the entry it landed on records it before it opens: the restore that
      // follows reads it there rather than closing the Chat the link opened.
      if (requested && target) {
        remember({
          chat: target.id,
          view: "chats",
          settings: false,
          search: false,
          section: null,
          bot: null,
        });
      }
      // A notification names the Card it is about: an Approval or a credential
      // request. Both are Cards in the stream, so the Chat's focus path takes
      // either identifier.
      if (target) {
        await selectConversation(
          target,
          requestedQuestion ?? requestedApproval ?? requestedCredential,
          requestedMessage,
        );
      }
    } catch (reason) {
      updateShell({ error: reason });
    } finally {
      updateShell({ busy: false });
    }
  }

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
        const messages = await commands.command<Message[]>(
          isGroup(chat) ? "conversation_read" : "chat_read",
          isGroup(chat) ? { conversation: chat.id } : { chat: chat.id },
        );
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
      const opened = await commands.command<ChatOpenResult>("chat_open", { bot: bot.id });
      const chat = opened.chat;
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
  ) {
    // The Chat on screen keeps its view (and its apps' frames) until they close.
    handOffChat(conversation.id);
    const generation = ++runGeneration;
    followed = null;
    setActivity(null);
    setStoppedActivity(null);
    setGroupActivities({});
    // The reader left the Chat that was open: no read of it is on its way, so
    // what the page kept live for it retires before the new Chat's read lands.
    if (chatState.activeChat) forgetLiveChat(chatState.activeChat.id);
    const group = isGroup(conversation) ? conversation : null;
    const chat = isGroup(conversation) ? null : conversation;
    updateChat({
      activeChat: chat,
      activeGroup: group,
      messages: [],
      files: {},
      approvals: [],
      groupApprovals: group ? chatState.groupApprovals : {},
      credentials: [],
      activeBot: null,
      activeComputer: null,
      submitting: false,
      queue: null,
      deciding: null,
      answering: null,
    });
    updateShell({ error: null });
    setFocus(focus ?? null);
    setFocusMessage(message ?? null);
    // Opening a Chat answers its new activity.
    setChatState((draft) => {
      draft.unread[conversation.id] = false;
    });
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
          commands.command<Message[]>("conversation_read", { conversation: conversation.id }),
          commands.command<GroupApproval[]>("approval_list", { chat: conversation.id }),
          commands.command<Group>("group_show", { group: conversation.id }),
          commands.command<FileSummary[]>("file_list", { chat: conversation.id }),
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
          commands.command<Message[]>("chat_read", { chat: conversation.id }),
          commands.command<FileSummary[]>("file_list", { chat: conversation.id }),
          commands.command<GroupApproval[]>("approval_list", { chat: conversation.id }),
          commands.command<BotResult>("bot_show", { bot: conversation.bot }),
          readChatVault(conversation.id),
          readQuestions(conversation.id),
        ]);
        messages = read;
        files = listed;
        approvals = cards;
        bot = known;
        vault = credentials;
        questions = asked;
        answered = bot.chat ? { ...conversation, ...bot.chat } : conversation;
      }
      if (generation !== runGeneration) return;
      // The answer about the Bot names its Chat too, and it is the newest word
      // about what that Chat does: the page takes it over the list's copy, so
      // the header, the badge and the composer all read the same projection.
      const shown = withCards(conversation.id, messages);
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
        activeComputer: bot?.computer ?? null,
      });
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
      if (!isGroup(answered) && answered.active_run !== null) {
        noteRun(answered.active_run, answered.id);
        setWait(setChatState, answered.active_run, answered.waiting ?? null);
      } else if (isGroup(answered)) {
        for (const summary of answered.active_runs) {
          noteRun(summary.run, answered.id, summary.bot);
          holdRun(
            setChatState,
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
      await restoreRun(answered, shown, generation);
    } catch (reason) {
      if (isCurrentChat(conversation, generation)) updateShell({ error: reason });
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

  // The Run a Group reader may follow: their own waiting Approval first, then
  // the newest active Run started by their own Message. Other members' Run
  // diagnostics are never requested.
  function ownGroupRun(group: Group, messages: Message[]): string | null {
    const waiting = (chatState.groupApprovals[group.id] ?? []).find(
      (card) =>
        !isAudienceApproval(card) && card.acting === account()?.id && isWaitingApproval(card),
    );
    if (waiting && !isAudienceApproval(waiting)) return waiting.run;
    const active = new Set(group.active_runs.map((summary) => summary.run));
    for (const message of [...messages].reverse()) {
      if (message.author.kind !== "user" || message.author.id !== account()?.id) continue;
      const run = message.runs?.find((candidate) => active.has(candidate)) ?? message.run;
      if (run && active.has(run)) return run;
    }
    return null;
  }

  async function restoreRun(chat: Conversation, messages: Message[], generation: number) {
    // The Run the Chat works on, in the Space's words. The page never guesses
    // which Run is the newest: a Chat that waits follows the Run that waits,
    // even when a later Run already works.
    const named = isGroup(chat) ? ownGroupRun(chat, messages) : chat.active_run;
    // A Chat the Space names no Run for keeps the state it was given: a failed
    // Chat stays failed. The Run the page reads there is history, and it only
    // fills that Chat's card. A Space that names no Run at all, an older one,
    // leaves the page to the newest request in the record.
    const run =
      named ??
      (!isGroup(chat) && named === null
        ? historyRun(messages, chat.status === "failed")
        : !isGroup(chat)
          ? newestRequestRun(messages)
          : null);
    if (!run || !isCurrentChat(chat, generation)) return;
    // Only a Run the Space named may write the Chat's state back.
    const holds = named !== null;
    // The page expects the Run it is about to read, so an answer about a Run
    // the Space no longer names is dropped: a Run the page only reads for its
    // history still fills its card, and a late answer about a Run the page
    // moved on from does not.
    expectRun(run);
    const sent = followVersion;
    const planRead = beginPlanRead(run);
    try {
      const view = await commands.command<RunView>("run_show", { run }, 10_000);
      if (!isCurrentChat(chat, generation)) return;
      // The page moved on to another Run while the answer was on its way.
      if (followVersion !== sent) return;
      if (expectedRun !== run) return;
      if (followed && followed.run !== run) return;
      if (holds) applyRunView(view, planRead);
      else restoreActivity(view, view.status === "failed" ? (view.error ?? null) : null, planRead);
      // A Run that answered is over: the Chat reads the record again for the
      // reply and the Files it produced.
      if (!isUnfinished(view.status)) await refreshActive(chat, generation);
    } catch {
      // A Run that is already gone leaves the recorded Messages in place.
    }
  }

  async function reconcileRun(chat: Conversation, messages: Message[], generation: number) {
    if (!isCurrentChat(chat, generation)) return;
    // The followed Run owns the Conversation. A Chat that follows none takes
    // the Run the Space names for it; a Group only reads the viewer's own Runs.
    const named = isGroup(chat) ? ownGroupRun(chat, messages) : chat.active_run;
    const run =
      followed?.run ??
      (isGroup(chat) ? named : named === null ? null : (named ?? newestRequestRun(messages)));
    if (!run || settledRuns.has(run)) return;
    // The page expects the Run it is about to read.
    expectRun(run);
    const sent = followVersion;
    const planRead = beginPlanRead(run);
    try {
      const view = await commands.command<RunView>("run_show", { run }, 10_000);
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
          commands.command<Message[]>("conversation_read", { conversation: chat.id }),
          commands.command<GroupApproval[]>("approval_list", { chat: chat.id }),
          commands.command<FileSummary[]>("file_list", { chat: chat.id }),
          readChatVault(chat.id),
        ]);
      } else {
        [messages, files, approvals, vault] = await Promise.all([
          commands.command<Message[]>("chat_read", { chat: chat.id }),
          commands.command<FileSummary[]>("file_list", { chat: chat.id }),
          commands.command<GroupApproval[]>("approval_list", { chat: chat.id }),
          readChatVault(chat.id),
        ]);
      }
      if (!isCurrentChat(chat, generation)) return;
      if (vault) {
        adoptChatCredentials(setChatState, vault.requests);
        applyRequestEvents();
      }
      const shown = withCards(chat.id, messages);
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
  ): Promise<SendOutcome> {
    const chat = activeConversation();
    if (!chat || chatState.submitting) return "failed";
    if (!isGroup(chat) && !chatState.activeBot) return "failed";
    if (!text && !file) return "failed";
    const generation = runGeneration;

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
      reply_to: route?.replyTo ?? null,
      file: uploaded?.id ?? null,
    };
    setChatState((draft) => {
      draft.messages.push(optimistic);
    });
    setPreview(setChatState, chat.id, previewOf(optimistic));
    try {
      const result = await commands.command<SendResult>("message_send", {
        chat: chat.id,
        text,
        ...(uploaded ? { file: uploaded.id } : {}),
        ...(route?.mentions && route.mentions.length > 0 ? { mentions: route.mentions } : {}),
        ...(route?.allBots ? { all_bots: true } : {}),
        ...(route?.replyTo ? { reply_to: route.replyTo } : {}),
      });
      // The Space accepted the Message. A Group names every Run it queued; a
      // Chat keeps its original single-Run answer.
      if (!isCurrentChat(chat, generation)) return "sent";
      if ("runs" in result) {
        for (const queued of result.runs) {
          noteRun(queued.run, chat.id, queued.bot);
          holdRun(setChatState, chat.id, queued.run, "queued");
          if (settledRuns.has(queued.run)) continue;
          if (isFollowing(queued.run)) advanceRun(queued.run, "queued", queued.position);
          else if (!followed) followRun(queued.run, "queued", queued.position);
        }
      } else {
        noteRun(result.run, chat.id, chatState.activeBot?.id);
        if (settledRuns.has(result.run)) {
          queueRefresh();
        } else if (isFollowing(result.run)) {
          advanceRun(result.run, "queued", result.position);
        } else {
          followRun(result.run, "queued", result.position);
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

  async function refreshProvidersModels() {
    const [providers, models] = await Promise.all([
      commands.command<Provider[]>("provider_list"),
      commands.command<Model[]>("model_list"),
    ]);
    updateShell({ providers, models });
  }

  // Reads the directory only when first run needs it. An unavailable catalog
  // leaves the custom endpoint form available instead of failing the workspace.
  async function loadVendors() {
    if (vendorsRead) return;
    vendorsRead = true;
    try {
      setVendors(await commands.command<CatalogVendor[]>("catalog_list"));
    } catch {
      setVendors([]);
    }
  }

  async function connectVendor(input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: ProviderProtocol | null;
    thinking: ThinkingLevel | null;
  }): Promise<boolean> {
    updateShell({ busy: true, error: null });
    try {
      const args: Record<string, unknown> = { vendor: input.vendor, api_key: input.apiKey };
      if (input.baseUrl) args.base_url = input.baseUrl;
      if (input.protocol) args.protocol = input.protocol;
      if (input.thinking) args.thinking = input.thinking;
      await commands.command<unknown>("provider_connect", args);
      await refreshProvidersModels();
      return true;
    } catch (reason) {
      updateShell({ error: reason });
      return false;
    } finally {
      updateShell({ busy: false });
    }
  }

  async function connectProvider(input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    model: string;
    contextLimit: number;
    maxOutput: number;
  }): Promise<boolean> {
    updateShell({ busy: true, error: null });
    try {
      await commands.command<unknown>("provider_add", {
        protocol: input.protocol,
        base_url: input.baseUrl,
        api_key: input.apiKey,
        models: [
          {
            name: input.model,
            context_limit: input.contextLimit,
            max_output: input.maxOutput,
            reads_images: false,
          },
        ],
        default_model: input.model,
      });
      await refreshProvidersModels();
      return true;
    } catch (reason) {
      updateShell({ error: reason });
      return false;
    } finally {
      updateShell({ busy: false });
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
  ): Promise<string | null> {
    // A Space with no Provider has no Model for a Bot to work with, so the
    // client makes none.
    if (providers().length === 0) return t("bots.new.noProvider");
    updateShell({ busy: true, error: null });
    let created: BotCreateResult;
    try {
      created = await commands.command<BotCreateResult>("bot_create", {
        name,
        ...(computer === undefined ? {} : { computer }),
        ...(picture === undefined ? {} : { picture }),
      });
    } catch (reason) {
      // The Space never confirmed the Bot, so the form may ask again.
      updateShell({ busy: false, error: reason });
      return messageFor(reason);
    }
    // The answer names the Chat by identity: the Space had not projected it
    // yet, so all the page holds of it is its name, and the Bot's own answer —
    // read when the Chat opens — and the events the create appended are what
    // project it.
    const opened = created.chat as Chat;
    // The Bot is there from here on, and the create's own answer carries it and
    // its Chat, so the page reads them from the answer rather than from the
    // lists: a list that cannot be read leaves the Bot on the screen.
    updateChat({
      bots: [...chatState.bots, created.bot].sort((left, right) => left.id.localeCompare(right.id)),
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
  ): Promise<string | null> {
    updateShell({ error: null });
    try {
      const created = await commands.command<{ group: string; created: boolean }>("group_create", {
        name,
        users,
        bots,
      });
      const group = await commands.command<Group>("group_show", { group: created.group });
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
      const shown = await commands.command<Group>("group_show", { group: group.id });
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

  function backToList() {
    // Leaving to the list is a switch too: the Chat's apps close before its view
    // leaves, exactly as when another Chat takes the screen.
    handOffChat(null);
    runGeneration += 1;
    followed = null;
    setActivity(null);
    setStoppedActivity(null);
    setGroupActivities({});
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

  // Reads the Bot list again, so a rename or a move shows in the roster.
  async function refreshBots() {
    try {
      const bots = await commands.command<Bot[]>("bot_list");
      updateChat({ bots: [...bots].sort((left, right) => left.id.localeCompare(right.id)) });
      const reading = chatState.activeChat;
      if (reading !== null && !bots.some((bot) => bot.id === reading.bot)) {
        // The Bot left this User's view, so its Chat goes with it: a User whose
        // access was taken away stops reading and sending at once, rather than
        // pressing a Chat whose every read the Space now refuses.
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
    } catch {
      // A failed read keeps the list the page already shows.
    }
  }

  // A deleted Bot leaves no details or private Chat. Its Group Messages stay;
  // the refreshed Group projection carries the name tombstone that renders them.
  async function applyBotDeleted(bot: string) {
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
      setView("chats");
      closeBotPage();
    }
    if (chatState.activeChat?.bot === bot) backToList();
    // Pages authored by the Bot are gone. Every open Card and viewer re-reads
    // through its access-checked route and settles on the private/closed state.
    setPageEvents((count) => count + 1);
    await Promise.all([refreshBots(), refreshGroups()]);
  }

  // Opens one Bot's page: the Bot, its Computer, the Computers it may move to,
  // its Models, and its rules.
  async function selectPageBot(bot: Bot) {
    pageGen += 1;
    setPageBotId(bot.id);
    updateChat({
      pageBot: null,
      pageComputer: null,
      rules: [],
      memories: emptyMemories(),
    });
    updateSettings({ manageError: null, managing: true });
    await reloadPageBot(bot.id);
  }

  // Applies one memory answer when it is newer than the one the page shows. A
  // read that lost the race answers about an older record, so its answer is
  // dropped and the newer one stays.
  function showMemories(read: number, memories: MemoryList) {
    if (read <= memoryShown) return;
    memoryShown = read;
    updateChat({ memories });
  }

  // Everything one Bot's page shows, read together so the Bot, its Computer,
  // the Computers it may move to, its Models, its rules, and its memory are one
  // answer rather than reads that can disagree with each other. The memory
  // answer takes its place in the order memory answers land in, so an event's
  // read that leaves later can land first without being overwritten.
  async function readBotPage(id: string) {
    const memoryRead = ++memoryReads;
    // The Bot's own answer names its owner, and that decides the reads below.
    const shown = await commands.command<BotResult>("bot_show", { bot: id });
    const owner = shown.bot.owner === account()?.id;
    const [computers, models, rules, memories, users, skills, mcps] = await Promise.all([
      owner ? commands.command<Computer[]>("computer_list") : Promise.resolve([] as Computer[]),
      owner ? commands.command<Model[]>("model_list") : Promise.resolve([] as Model[]),
      owner ? commands.command<Rule[]>("rule_list", { bot: id }) : Promise.resolve([] as Rule[]),
      commands.command<MemoryList>("memory_list", { bot: id }),
      commands.command<User[]>("user_list"),
      owner ? commands.command<Skill[]>("skill_list", {}) : Promise.resolve([] as Skill[]),
      owner ? commands.command<McpServer[]>("mcp_list") : Promise.resolve([] as McpServer[]),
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
      memoryRead,
      memories,
    };
  }

  // Reads the Bot page again from the Space. A read that lands after the User
  // opened another Bot is dropped.
  async function reloadPageBot(id: string) {
    const gen = pageGen;
    updateSettings({ managing: true });
    try {
      const { page, memoryRead, memories } = await readBotPage(id);
      if (gen !== pageGen) return;
      const { models, ...botPage } = page;
      updateChat(botPage);
      // A Bot another User owns hides its Space's Models from this reader. The
      // catalog the roster and Settings read is the Space's own answer, so a
      // shared Bot's empty list does not replace it.
      if (page.pageBot.owner === account()?.id) updateShell({ models });
      updateSettings({ managing: false });
      showMemories(memoryRead, memories);
      // A memory change that landed while this read was on its way is newer
      // than its answer, so the page reads memory once more.
      if (memoryStale) void refreshMemories();
    } catch (reason) {
      if (gen !== pageGen) return;
      updateSettings({ manageError: reason, managing: false });
    }
  }

  // Sends one Bot change and reads the Bot again, so the page shows what the
  // Space holds. It answers whether the Space accepted the change.
  async function updateBot(patch: Record<string, unknown>): Promise<boolean> {
    const id = chatState.pageBot?.id;
    if (!id) return false;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.command("bot_update", { bot: id, ...patch });
      // A write that lands after the User opened another Bot is dropped: the
      // page it would write belongs to a Bot the User is no longer reading. The
      // answer is checked again before the page is written, because the User
      // may have moved on while the second read was on its way.
      if (gen !== pageGen) return false;
      const { page, memoryRead, memories } = await readBotPage(id);
      if (gen !== pageGen) return false;
      const { models, ...botPage } = page;
      updateChat(botPage);
      updateShell({ models });
      updateSettings({ managing: false });
      showMemories(memoryRead, memories);
      if (memoryStale) void refreshMemories();
      await refreshBots();
      return true;
    } catch (reason) {
      if (gen !== pageGen) return false;
      updateSettings({ manageError: reason, managing: false });
      return false;
    }
  }

  async function renameBot(name: string) {
    await updateBot({ name });
  }

  async function deleteBot(): Promise<string | null> {
    const bot = chatState.pageBot;
    if (!bot || bot.owner !== account()?.id) return t("error.generic");
    updateShell({ error: null });
    try {
      await commands.command("bot_delete", { bot: bot.id });
      await applyBotDeleted(bot.id);
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function setResponseMode(mode: ResponseMode): Promise<boolean> {
    return updateBot({ response_mode: mode });
  }

  // Changes who else may use the Bot. Only the owner's page offers this, and
  // the Space answers with the Bot as its owner sees it, so the page reads the
  // Bot and the roster again.
  async function updateBotAccess(access: BotAccess): Promise<boolean> {
    const id = chatState.pageBot?.id;
    if (!id) return false;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.command("bot_sharing", { bot: id, access });
      if (gen !== pageGen) return false;
      const { page, memoryRead, memories } = await readBotPage(id);
      if (gen !== pageGen) return false;
      updateChat({ ...page });
      updateSettings({ managing: false });
      showMemories(memoryRead, memories);
      if (memoryStale) void refreshMemories();
      await refreshBots();
      return true;
    } catch (reason) {
      if (gen !== pageGen) return false;
      updateSettings({ manageError: reason, managing: false });
      return false;
    }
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
    return updateBot(patch);
  }

  async function grantFolder(path: string) {
    await updateBot({ grant_add: path });
  }

  async function dropGrant(path: string) {
    await updateBot({ grant_remove: path });
  }

  // Widening a Bot's access carries the owner's answer at the current consent
  // version; an older client cannot turn full access on without it.
  async function setFullAccess(on: boolean) {
    const consent = on
      ? { full_access: true, full_access_consent: FULL_ACCESS_CONSENT }
      : { full_access: false };
    await updateBot(consent);
  }

  async function moveBotTo(computer: string) {
    const id = chatState.pageBot?.id;
    if (!id) return;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.command("bot_move", { bot: id, computer });
      if (gen !== pageGen) return;
      const { page, memoryRead, memories } = await readBotPage(id);
      if (gen !== pageGen) return;
      const { models, ...botPage } = page;
      updateChat(botPage);
      updateShell({ models });
      updateSettings({ managing: false });
      showMemories(memoryRead, memories);
      if (memoryStale) void refreshMemories();
      await refreshBots();
    } catch (reason) {
      if (gen !== pageGen) return;
      updateSettings({ manageError: reason, managing: false });
    }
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

  // Reads the Computers this Space can use, which the Settings surface lists and
  // a Bot page moves between.
  async function refreshComputers() {
    try {
      const computers = await commands.command<Computer[]>("computer_list");
      updateChat({ computers });
    } catch {
      // A failed read keeps the Computers the page already shows.
    }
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
  // Revokes a Local Computer's credential. The machine's daemon stops on its
  // Revokes a Local Computer's credential. The machine's daemon stops on its
  // next answer, and the record stays listed offline until it pairs again.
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

  // Reads one Bot's rules again, so a change shows without a page reload. A
  // read that lands after the User opened another Bot is dropped.
  async function refreshRules() {
    const id = chatState.pageBot?.id;
    if (!id) return;
    const gen = pageGen;
    try {
      const rules = await commands.command<Rule[]>("rule_list", { bot: id });
      if (gen !== pageGen) return;
      updateChat({ rules });
    } catch {
      // A failed read keeps the rules the page already shows.
    }
  }

  // Sends one rule change and reads the Bot's rules again, so a change shows
  // without a page reload. A write that lands after the User opened another Bot
  // is dropped: the rules it would write belong to a Bot the User is not
  // reading, and they may have moved on while the second read was on its way.
  async function writeRule(
    id: string,
    name: "rule_add" | "rule_remove",
    args: Record<string, unknown>,
  ) {
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.command(name, args);
      if (gen !== pageGen) return;
      const rules = await commands.command<Rule[]>("rule_list", { bot: id });
      if (gen !== pageGen) return;
      updateChat({ rules });
      updateSettings({ managing: false });
    } catch (reason) {
      if (gen !== pageGen) return;
      updateSettings({ manageError: reason, managing: false });
    }
  }

  async function addRule(rule: {
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
  }) {
    const id = chatState.pageBot?.id;
    if (!id) return;
    await writeRule(id, "rule_add", { bot: id, ...rule });
  }

  async function removeRule(rule: string) {
    const id = chatState.pageBot?.id;
    if (!id) return;
    await writeRule(id, "rule_remove", { rule });
  }

  // Reads one Bot's memory again, so a change shows without a page reload. It
  // targets the Bot the page names even before the page has its first answer,
  // and keeps reading while changes land: the page applies only the newest
  // answer, whichever read lands last. A read that lands after the User opened
  // another Bot is dropped.
  async function refreshMemories() {
    const id = pageBotId();
    if (!id) return;
    if (memoryReading) {
      // The read on its way may predate this change, so it reads once more when
      // it lands rather than letting a second read race it.
      memoryStale = true;
      return;
    }
    memoryReading = true;
    const gen = pageGen;
    try {
      do {
        // This read starts after every change seen so far, so it answers about
        // all of them.
        memoryStale = false;
        const read = ++memoryReads;
        try {
          const memories = await commands.command<MemoryList>("memory_list", { bot: id });
          if (gen !== pageGen) return;
          showMemories(read, memories);
        } catch {
          // A failed read keeps the memory the page already shows.
        }
      } while (memoryStale && gen === pageGen);
    } finally {
      memoryReading = false;
      // A change waited for this read while the page moved on, so the page the
      // change belongs to reads now rather than waiting for another event.
      if (memoryStale) void refreshMemories();
    }
  }

  // Clears one memory entry and reads the Bot's memory again, so the list and
  // the room each kind has left follow. A write that lands after the User
  // opened another Bot is dropped: the entry it would clear belongs to a Bot
  // the User is no longer reading.
  async function removeMemory(memory: string) {
    const id = chatState.pageBot?.id;
    if (!id) return;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.command("memory_remove", { bot: id, memory });
      if (gen !== pageGen) return;
      // The removal's read takes its place behind any read already on its way,
      // so an older answer cannot bring the entry back.
      const read = ++memoryReads;
      const memories = await commands.command<MemoryList>("memory_list", { bot: id });
      if (gen !== pageGen) return;
      showMemories(read, memories);
      updateSettings({ managing: false });
    } catch (reason) {
      if (gen !== pageGen) return;
      updateSettings({ manageError: reason, managing: false });
    }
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
  // What each Chat is doing, for the roster row that names it.
  const chatStates = createMemo<Record<string, ChatStatus>>(() => {
    const states: Record<string, ChatStatus> = {};
    for (const chat of chatState.chats) {
      // The Chat on screen carries the Bot's own word about it, which is newer
      // than the list's, so its mark reads the same as its header.
      const shown = chatState.activeChat?.id === chat.id ? chatState.activeChat : chat;
      states[chat.id] = statusOf(shown);
    }
    return states;
  });

  // How far the plan of each Chat's working Run has come, for the list's Working
  // badge. The page keeps plans for every Run it hears about, so a Chat it is not
  // reading still names the done count; a Run with no plan the page knows leaves
  // the mark as it was.
  const chatProgress = createMemo<Record<string, PlanProgress>>(() => {
    const known = plans();
    const progress: Record<string, PlanProgress> = {};
    for (const chat of chatState.chats) {
      const runs = chatState.runs[chat.id];
      if (!runs) continue;
      const working = Object.keys(runs.active).find((run) => runs.active[run] === "running");
      if (working === undefined) continue;
      // The record's own words are newer than the Space's cold answer; a Chat
      // the page never opened takes the progress its list answer carries.
      const plan = known[working];
      if (plan !== undefined) {
        // The record named this Run's plan: a cleared one carries no count,
        // whatever the cold answer said before.
        if (plan.length === 0) continue;
        // The roster badge and the Chat's plan bar read one count rule.
        progress[chat.id] = planProgress(plan);
      } else if (chat.active_run === working && chat.plan) {
        // The saved count names the run the Chat follows, so it stays with that
        // run even when the saved status is older than the live one.
        progress[chat.id] = { done: chat.plan.done, total: chat.plan.total };
      }
    }
    return progress;
  });

  const groupStates = createMemo<Record<string, ChatStatus>>(() => {
    const states: Record<string, ChatStatus> = {};
    for (const group of chatState.groups) {
      const shown = chatState.activeGroup?.id === group.id ? chatState.activeGroup : group;
      states[group.id] = statusOf(shown);
    }
    return states;
  });

  const groupProgress = createMemo<Record<string, PlanProgress>>(() => {
    const progress: Record<string, PlanProgress> = {};
    for (const group of chatState.groups) {
      const summary = group.active_runs.find((run) => run.status === "running" && run.plan);
      if (summary?.plan)
        progress[group.id] = { done: summary.plan.done, total: summary.plan.total };
    }
    return progress;
  });

  // Waiting is a Group state, but only the Acting User sees “for you”. The
  // bounded Approval projections name the User the Group waits for.
  const groupWaitingOn = (group: Group): string | null | undefined => {
    if (statusOf(group) !== "waiting") return undefined;
    const waiting = (chatState.groupApprovals[group.id] ?? []).filter(isWaitingApproval);
    const own = waiting.find(
      (card) => (isAudienceApproval(card) ? card.waiting_on : card.acting) === account()?.id,
    );
    if (own) return account()?.id ?? null;
    const another = waiting[0];
    if (!another) return null;
    return isAudienceApproval(another) ? another.waiting_on : (another.acting ?? null);
  };

  // Every approval, credential request, and takeover request that waits for the
  // User, one entry each. Opening its Chat does not answer it, so a Chat the
  // User is reading stays listed until its answer is sent; a takeover leaves
  // when it is answered or the claim takes the screen.
  const attentionEntries = createMemo<AttentionEntry[]>(() => {
    const questions: AttentionEntry[] = Object.values(chatState.questions)
      .filter(
        (question) =>
          question.acting === account()?.id &&
          !question.decision &&
          !question.expired &&
          question.closed !== true,
      )
      .flatMap((question): AttentionEntry[] => {
        const chat = chatState.chats.find((known) => known.id === question.chat);
        if (!chat) return [];
        return [
          {
            kind: "question",
            question,
            chat,
            botName: chatState.bots.find((bot) => bot.id === chat.bot)?.name ?? "Bot",
            detail: t("chat.waiting.question"),
          },
        ];
      });
    const approvals: AttentionEntry[] = Object.values(chatState.pending)
      .sort((left, right) => left.approval.localeCompare(right.approval))
      .flatMap((approval): AttentionEntry[] => {
        const chat = chatState.chats.find((known) => known.id === approval.chat);
        if (!chat) return [];
        return [
          {
            kind: "approval",
            approval,
            chat,
            botName: chatState.bots.find((bot) => bot.id === chat.bot)?.name ?? "Bot",
            detail: `${approval.tool} · ${approval.summary}`,
          },
        ];
      });
    const requests: AttentionEntry[] = Object.values(chatState.requests)
      .filter((request) => !isRequestAnswered(request))
      .flatMap((request): AttentionEntry[] => {
        const chat = chatState.chats.find((known) => known.id === request.chat);
        if (!chat) return [];
        return [
          {
            kind: "credential",
            request,
            chat,
            botName: chatState.bots.find((bot) => bot.id === chat.bot)?.name ?? "Bot",
            detail: request.label,
          },
        ];
      });
    // A takeover request in a Chat the User is not reading is still theirs to
    // answer: the roster names it by the request's identity, so it leaves only
    // when the User answers or the claim takes the screen. A claim turns the
    // wait into a wait for control, which is no request to answer.
    const takeovers: AttentionEntry[] = Object.entries(chatState.waits)
      .filter(([, wait]) => wait.reason === "takeover" && wait.answer !== "not_now")
      .sort(([left], [right]) => left.localeCompare(right))
      .flatMap(([run, wait]) => {
        const chat = chatState.chats.find((known) => known.id === runChats.get(run));
        if (!chat) return [];
        return [
          {
            kind: "takeover" as const,
            run,
            wait,
            chat,
            botName: chatState.bots.find((bot) => bot.id === chat.bot)?.name ?? "Bot",
            detail: t("attention.takeover.detail"),
          },
        ];
      });
    return [...approvals, ...questions, ...requests, ...takeovers].sort((left, right) =>
      attentionId(left).localeCompare(attentionId(right)),
    );
  });

  // How many Bots wait on the User: one Bot with an approval and a credential
  // request is one Bot waiting, not two requests. An entry the page cannot
  // place in a Chat still counts once, because a Bot is behind it.
  const waitingBots = createMemo(() => {
    const bots = new Set<string>();
    for (const entry of attentionEntries()) bots.add(entry.chat.bot);
    for (const approval of Object.values(chatState.pending)) bots.add(approval.bot);
    return bots.size;
  });

  const chatStatus = (): ChatStatus => {
    const current = activeConversation();
    return current ? statusOf(current) : "idle";
  };
  const holdsChat = (status: ChatStatus) => status === "working" || status === "waiting";
  // The Run the Chat on screen waits for its screen in: the one the Space names
  // as the Chat's, and whose wait the record named.
  const waitingRunOf = (): string | null => chatState.activeChat?.active_run ?? null;
  const waitingOf = (): RunWait | null => {
    const run = waitingRunOf();
    return run === null ? null : (chatState.waits[run] ?? null);
  };

  // What the activity card shows: the followed Run's activity while it works,
  // and one line with the reason once it failed. A Run waiting in the queue has
  // done nothing yet, and a Run waiting for an approval shows its card instead.
  // The step the followed Run holds, as the projection of its Chat's Runs has
  // it: the record gave it that word, so it is what the page renders from.
  const followedStep = () => {
    const run = followed?.run;
    if (!run) return null;
    const chat = activeId() ?? runChats.get(run);
    return (chat !== undefined ? chatState.runs[chat]?.active[run] : undefined) ?? null;
  };
  const shownActivity = () => {
    // Read first, so the render follows the Run's activity whichever way the
    // Run it follows is holding.
    const shown = activity();
    if (!followed) return chatStatus() === "failed" ? shown : null;
    return followedStep() === "running" ? shown : null;
  };
  const shownActivities = (): RunActivity[] =>
    chatState.activeGroup ? Object.values(groupActivities()) : shownActivity() ? [activity()!] : [];

  // The Chat on screen works or waits for an approval: a Message sent now
  // redirects that Run instead of waiting for it.
  const busyChat = () => holdsChat(chatStatus()) || chatState.queue !== null;

  // A Run can be stopped while it works or waits. A queued Run has done nothing
  // to stop, and a Run that ended has nothing left; neither shows a Stop.
  const canStop = () => {
    // Read a signal first: the followed Run lives outside one, so a control
    // that only read it would never hear the Run arrive. The Chat's projection
    // and the live card move whenever the follow does.
    const id = activeId();
    const runs = id ? chatState.runs[id] : undefined;
    const live = activity();
    const step = followedStep();
    return !!runs && !!live && (step === "running" || step === "waiting");
  };

  // The shell's handles on the runtime: a sign-out resets what the page follows,
  // a Bot page closes its read generation, and the app's cleanup stops the
  // timers the runtime owns.
  function resetSession(): void {
    notifications.reset();
    presence.stop();
    mutesLoaded = false;
    following = false;
    pageGen += 1;
    runGeneration += 1;
    followed = null;
    expectedRun = null;
    followVersion = 0;
    calibrateEvents = null;
    vendorsRead = false;
    setVendors([]);
  }

  function invalidateBotReads(): void {
    pageGen += 1;
  }

  function closeBotPage(): void {
    pageGen += 1;
    setPageBotId(null);
    updateChat({
      pageBot: null,
      pageComputer: null,
      rules: [],
      memories: emptyMemories(),
    });
    updateSettings({ manageError: null });
  }

  function dispose(): void {
    presence.stop();
    commands.onConnectionChange = null;
    if (refreshTimer !== null) {
      window.clearTimeout(refreshTimer);
      refreshTimer = null;
    }
    if (handoffTimer !== null) {
      window.clearTimeout(handoffTimer);
      handoffTimer = null;
    }
  }

  return {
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
    connectVendor,
    connectProvider,
    createBot,
    deleteBot,
    createGroup,
    changeGroupMember,
    deleteGroup,
    decideApproval,
    decideQuestion,
    decideTakeover,
    declineCredential,
    dispose,
    dropGrant,
    finishChatRetire,
    focus,
    focusMessage,
    grantFolder,
    groupProgress,
    groupStates,
    groupWaitingOn,
    handleRecordEvent,
    invalidateBotReads,
    loadVendors,
    leavingChat,
    loadWorkspace,
    loadMutes: notifications.loadMutes,
    moveBotTo,
    notificationBusy: notifications.busy,
    notificationMuted: notifications.muted,
    setNotificationMuted: notifications.setMuted,
    openBotChat,
    openBotPanel,
    pageBotId,
    pageEvents,
    fileEvents,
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
    selectGroup,
    selectPageBot,
    sendMessage,
    leaveGroup,
    setFocus,
    setFocusMessage,
    setFullAccess,
    setPageBotId,
    setResponseMode,
    setScreenOpen,
    setTakeoverClaim,
    shownActivity,
    shownActivities,
    startFollowing,
    stopRun,
    stoppedActivity,
    takeoverClaim,
    updateBotAccess,
    vendors,
    waitingBots,
    waitingOf,
    waitingRunOf,
  };
}
