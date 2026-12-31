// Opening and leaving a Conversation: the reads that fill a Chat's first paint,
// the history entry the phone records, and the retirement of what the page held
// live for the Chat the reader left.
import type { StoreSetter } from "solid-js";
import type {
  Approval,
  Bot,
  BotResult,
  Chat,
  Commands,
  Computer,
  Conversation,
  FileSummary,
  Group,
  GroupApproval,
  Message,
  QuestionView,
  RunActivity,
  VaultList,
  VaultRequest,
} from "@/shared/api";
import { indexFiles, isGroup } from "@/shared/api";
import {
  byApproval,
  isAudienceApproval,
  mergeApprovals,
  mergeGroupApprovals,
} from "@/shared/lib/chat";
import { ProtocolError } from "@/shared/lib/errors";
import { compareSeq, sameJson } from "@/shared/lib/primitives";
import type {
  ConversationCache,
  ConversationCacheToken,
  ConversationSnapshot,
  ConversationSnapshotDraft,
} from "./conversationCache";
import { mergeCredentials } from "./credentials";
import { mergeRefreshedMessages, prependEarlierMessages, unpackMessagePage } from "./messages";
import { isTabVisible } from "./readState";
import type { RunStep } from "./runs";
import type { ChatRouteScreen, ChatView, WrittenScreen } from "./runtime";
import type { RuntimeEpochs } from "./runtimeEpochs";
import type { ChatState } from "./store";
import {
  adoptChatCredentials,
  conversationLoadPatch,
  mergeFiles,
  rememberApprovalSeqs,
  setWait,
} from "./store";

export interface ConversationDeps {
  commands: Commands;
  epochs: RuntimeEpochs;
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  updateShell(patch: { error?: unknown }): void;
  activeConversation(): Conversation | null;
  activeId(): string | null;
  isCurrentChat(chat: Conversation, generation: number): boolean;
  isMobile(): boolean;
  remember(screen: ChatRouteScreen, force?: boolean, replace?: boolean): void;
  screenOf(written: unknown): WrittenScreen;
  setView(view: ChatView): void;
  handOffChat(chat: string | null): void;
  dropFollowed(): void;
  clearUsage(): void;
  clearActivities(): void;
  forgetChat(chat: string): void;
  noteConversationRead(chat: string): void;
  captureOpenReadSeq?(conversation: string): void;
  markConversationRead?(conversation: string, seq?: string | null): void;
  setManualUnread?(conversation: string, unread: boolean): void;
  isGroupStreamVisible?(): boolean;
  resetGroupStreamVisible?(): void;
  finishInitialOpen(): void;
  setFocus(focus: string | null): void;
  setFocusMessage(message: string | null): void;
  focus?(): string | null;
  focusMessage?(): string | null;
  readQuestions(conversation: string): Promise<QuestionView[] | null>;
  readChatVault(chat: string): Promise<VaultList | null>;
  adoptQuestions(questions: QuestionView[]): void;
  applyApprovalEvents(): void;
  applyRequestEvents(): void;
  noteThreads(messages: Message[]): void;
  setThread?: (run: string, thread: string) => void;
  seedBackground(chat: string, background: Chat["background"] | undefined): void;
  seedChats(chats: Chat[]): void;
  attachCards(messages: Message[]): Message[];
  withCards(chat: string, messages: Message[]): Message[];
  refreshOpenComputers(): Promise<void>;
  refreshBots(): Promise<boolean>;
  refreshGroups?(): Promise<unknown>;
  reconnectNow?(): void;
  isSubagentRun(run: string | null | undefined): boolean;
  noteRun(run: string, chat: string, bot?: string | null): void;
  holdChatRun(chat: string, run: string, step: RunStep): void;
  restoreRun(chat: Conversation, messages: Message[], generation: number): Promise<boolean>;
  refreshActive(chat: Conversation, generation: number): Promise<void>;
  settleCurrentRun(generation: number): Promise<void>;
  computerChangeGeneration(): number;
  refreshComputers(): Promise<void>;
  isBoardConversation(conversation: string): boolean;
  cache: ConversationCache;
  // Drops the Thread and Group-workspace snapshots of a Conversation that is
  // no longer readable.
  evictThreadCache?(conversationId: string): void;
  captureActivity(): { activity: RunActivity | null; stoppedActivity: RunActivity | null };
  restoreActivitySnapshot(activity: RunActivity | null, stoppedActivity: RunActivity | null): void;
  followCachedRun(run: string, step: RunStep, startedAt?: string | null): void;
}

interface ConversationReadResult {
  messages: Message[];
  hasMore: boolean;
  olderCursor: string | null;
  approvals: GroupApproval[];
  answered: Conversation;
  files: FileSummary[];
  bot: BotResult | null;
  vault: VaultList | null;
  questions: QuestionView[] | null;
}

interface CachedActivityState {
  activity: RunActivity | null;
  stoppedActivity: RunActivity | null;
  followedRun: string | null;
  followedStep: RunStep;
}

interface HydratedConversation extends CachedActivityState {
  conversation: Conversation;
  approvals: Approval[];
  credentials: VaultRequest[];
  bot: Bot | null;
  computer: Computer | null;
}

function isAccessLost(reason: unknown): boolean {
  if (reason instanceof ProtocolError) {
    return reason.code === "forbidden" || reason.code === "not_found";
  }
  if (typeof reason === "object" && reason !== null) {
    const value = reason as { code?: unknown; status?: unknown };
    if (value.code === "forbidden" || value.code === "not_found") return true;
    if (value.status === 403 || value.status === 404) return true;
  }
  return false;
}

// Keeps the previous object when a refreshed read carries the same JSON, so
// downstream effects do not re-run for an unchanged Bot, Computer, or
// Conversation.
function keepSame<T>(previous: T | null, next: T | null): T | null {
  if (previous === next) return previous;
  if (previous !== null && next !== null && sameJson(previous, next)) return previous;
  return next;
}

export function createConversationRuntime(deps: ConversationDeps) {
  async function openBotChat(
    bot: Bot,
    options: { leaveSettingsTo?: (chat: Chat) => void; replace?: boolean } = {},
  ) {
    const known = deps.chat.chats.find((chat) => chat.bot === bot.id);
    deps.setView("chats");
    if (known !== undefined) {
      options.leaveSettingsTo?.(known);
      // Choosing a Chat is a step of its own: the phone's history gets an entry,
      // so its system Back closes the Chat the way the page's own Back does.
      deps.remember(
        {
          chat: known.id,
          view: "chats",
          settings: false,
          search: false,
          section: null,
          bot: null,
        },
        false,
        options.replace,
      );
      await selectChat(known);
      return;
    }
    try {
      const navigation = deps.epochs.navigation();
      const opened = await deps.commands.command("chat_open", { bot: bot.id });
      if (
        navigation !== deps.epochs.navigation() ||
        !deps.chat.bots.some((known) => known.id === bot.id)
      ) {
        return;
      }
      const chat = opened.chat;
      deps.seedChats([chat]);
      if (!deps.chat.chats.some((held) => held.id === chat.id)) {
        deps.updateChat({
          chats: [...deps.chat.chats, chat].sort((left, right) => left.id.localeCompare(right.id)),
        });
      }
      options.leaveSettingsTo?.(chat);
      deps.remember(
        {
          chat: chat.id,
          view: "chats",
          settings: false,
          search: false,
          section: null,
          bot: null,
        },
        false,
        options.replace,
      );
      await selectChat(chat);
    } catch (reason) {
      // A Bot the Space no longer allows shows its refusal where the Chat would
      // have been; reading the Bot list again takes the row off the roster, so
      // a stale row cannot be pressed twice.
      deps.updateShell({ error: reason });
      void deps.refreshBots();
    }
  }

  // A cached empty Conversation is stale when the roster already knows of a
  // Message for it: the reader must not flash the "say hello" empty state.
  function hasKnownMessages(chat: ChatState, id: string): boolean {
    const preview = chat.previews[id];
    const previewed =
      preview != null &&
      !("error" in preview) &&
      (preview.text.trim() !== "" || preview.file === true || preview.card === true);
    const latest = chat.latestMainSeqs[id];
    return previewed || (latest !== undefined && latest !== "0");
  }

  function prefillBotFor(conversation: Conversation): {
    bot: Bot | null;
    computer: Computer | null;
  } {
    if (isGroup(conversation)) {
      return { bot: null, computer: null };
    }
    const bot = deps.chat.bots.find((known) => known.id === conversation.bot) ?? null;
    const computer = bot?.computer
      ? (deps.chat.computers.find((known) => known.id === bot.computer) ?? null)
      : null;
    return { bot, computer };
  }

  function captureSnapshot(conversation: Conversation): ConversationSnapshotDraft {
    const groupTarget = isGroup(conversation);
    const current = groupTarget ? deps.chat.activeGroup : deps.chat.activeChat;
    const activity = deps.captureActivity();
    return {
      kind: groupTarget ? "group" : "chat",
      conversation: current ?? conversation,
      messages: deps.chat.messages,
      hasEarlierMessages: deps.chat.hasEarlierMessages,
      olderCursor: deps.chat.olderCursor,
      files: deps.chat.files,
      approvals: groupTarget ? [] : deps.chat.approvals,
      credentials: deps.chat.credentials,
      bot: deps.chat.activeBot,
      computer: deps.chat.activeComputer,
      computerGeneration: deps.computerChangeGeneration(),
      activity: activity.activity,
      stoppedActivity: activity.stoppedActivity,
      detachedMessageIds: deps.chat.detachedMessageIds,
    };
  }

  function cachedActivityState(
    conversation: Conversation,
    cached: ConversationSnapshot,
  ): CachedActivityState {
    const id = conversation.id;
    const runs = deps.chat.runs[id];
    const active = runs?.active ?? {};
    const last = runs?.last ?? null;
    const groupTarget = isGroup(conversation);
    let activity = cached.activity;
    if (activity !== null) {
      const runActive = active[activity.run] !== undefined;
      const runFailed =
        activity.failed === true && (last === "failed" || conversation.status === "failed");
      const runNamed =
        !groupTarget &&
        (conversation as Chat).active_run === activity.run &&
        activity.failed !== true;
      if (!runActive && !runFailed && !runNamed) activity = null;
    }
    let stoppedActivity = cached.stoppedActivity;
    if (stoppedActivity !== null && last !== "stopped") stoppedActivity = null;
    let followedRun: string | null = null;
    let followedStep: RunStep = "running";
    if (activity !== null && activity.failed !== true) {
      const activeStep = active[activity.run];
      if (activeStep !== undefined) {
        followedRun = activity.run;
        followedStep = activeStep;
      } else if (!groupTarget && (conversation as Chat).active_run === activity.run) {
        followedRun = activity.run;
        followedStep = conversation.status === "waiting" ? "waiting" : "running";
      }
    }
    return { activity, stoppedActivity, followedRun, followedStep };
  }

  function hydrateConversation(
    conversation: Conversation,
    cached: ConversationSnapshot,
  ): HydratedConversation {
    const id = conversation.id;
    const groupTarget = isGroup(conversation);
    const liveConversation = groupTarget
      ? deps.chat.groups.find((known) => known.id === id)
      : deps.chat.chats.find((known) => known.id === id);
    const mergedConversation = (
      liveConversation ? { ...cached.conversation, ...liveConversation } : cached.conversation
    ) as Conversation;
    const botId = isGroup(mergedConversation) ? null : mergedConversation.bot;
    const liveBot = botId ? (deps.chat.bots.find((known) => known.id === botId) ?? null) : null;
    const bot = liveBot ?? cached.bot;
    const generation = deps.computerChangeGeneration();
    let computer = cached.computerGeneration === generation ? cached.computer : null;
    const computerId = bot?.computer ?? cached.bot?.computer ?? cached.computer?.id ?? null;
    if (computerId !== null) {
      const liveComputer = deps.chat.computers.find((known) => known.id === computerId) ?? null;
      if (liveComputer) computer = liveComputer;
    }
    const approvals: Approval[] = [];
    if (!groupTarget) {
      const pending = deps.chat.pending;
      const decisions = deps.chat.approvalDecisions;
      const seen = new Set<string>();
      for (const card of cached.approvals) {
        seen.add(card.approval);
        let next = card;
        const waiting = pending[card.approval];
        if (waiting) next = { ...next, ...waiting };
        const decision = decisions[card.approval];
        if (decision) {
          next = {
            ...next,
            decided: decision.decided,
            ...(decision.lasting === undefined ? {} : { decidedLasting: decision.lasting }),
            ...(decision.outgoingDraft === undefined
              ? {}
              : { decided_outgoing_draft: decision.outgoingDraft }),
          };
        }
        approvals.push(next);
      }
      for (const waiting of Object.values(pending)) {
        if (waiting.chat !== id || seen.has(waiting.approval)) continue;
        approvals.push(waiting);
      }
      approvals.sort(byApproval);
    }
    const liveRequests = Object.values(deps.chat.requests).filter((request) => request.chat === id);
    const credentials = mergeCredentials(liveRequests, cached.credentials);
    return {
      conversation: mergedConversation,
      approvals,
      credentials,
      bot,
      computer,
      ...cachedActivityState(mergedConversation, cached),
    };
  }

  function beginOptimisticRead(conversation: Conversation): boolean {
    if (isGroup(conversation) || !isTabVisible()) return false;
    deps.captureOpenReadSeq?.(conversation.id);
    deps.noteConversationRead(conversation.id);
    if (deps.markConversationRead) {
      deps.markConversationRead(conversation.id);
    } else {
      deps.setChatState((draft) => {
        draft.unread[conversation.id] = false;
      });
    }
    return true;
  }

  async function fetchConversation(conversation: Conversation): Promise<ConversationReadResult> {
    if (isGroup(conversation)) {
      const [read, cards, shown, listed, asked, requests] = await Promise.all([
        deps.commands.command("conversation_read", {
          conversation: conversation.id,
          roots_only: true,
          limit: 50,
        }),
        deps.commands.command("approval_list", { chat: conversation.id }),
        deps.commands.command("group_show", { group: conversation.id }),
        deps.commands.command("file_list", { chat: conversation.id }),
        deps.readQuestions(conversation.id),
        deps.readChatVault(conversation.id),
      ]);
      const page = unpackMessagePage(read);
      return {
        messages: page.messages,
        hasMore: page.has_more,
        olderCursor: page.older_cursor ?? null,
        approvals: cards,
        answered: { ...conversation, ...shown },
        files: listed,
        bot: null,
        vault: requests,
        questions: asked,
      };
    }
    const [read, listed, cards, known, credentials, asked] = await Promise.all([
      deps.commands.command("chat_read", { chat: conversation.id, limit: 50 }),
      deps.commands.command("file_list", { chat: conversation.id }),
      deps.commands.command("approval_list", { chat: conversation.id }),
      conversation.bot_usable === false
        ? Promise.resolve(null)
        : deps.commands.command("bot_show", { bot: conversation.bot }),
      deps.readChatVault(conversation.id),
      deps.readQuestions(conversation.id),
    ]);
    const page = unpackMessagePage(read);
    return {
      messages: page.messages,
      hasMore: page.has_more,
      olderCursor: page.older_cursor ?? null,
      approvals: cards,
      answered: known?.chat ? { ...conversation, ...known.chat } : conversation,
      files: listed,
      bot: known,
      vault: credentials,
      questions: asked,
    };
  }

  function applyConversationRead(
    conversation: Conversation,
    data: ConversationReadResult,
    options: {
      hot: boolean;
      focus?: string | null;
      message?: string | null;
      thread?: string | null;
      deepLink?: Message;
      wasManualUnread: boolean;
      optimisticallyRead: boolean;
      computerGeneration: number;
    },
  ): { answered: Conversation; merged: Message[] } | null {
    const id = conversation.id;
    const answered = data.answered;
    const groupTarget = isGroup(answered);
    const freshShown = deps.withCards(id, data.messages);
    if (groupTarget) deps.noteThreads(freshShown);
    const previous = deps.chat.messages;
    let merged = mergeRefreshedMessages(previous, freshShown, data.hasMore);
    let hasEarlier = data.hasMore;
    let olderCursor = data.olderCursor;
    if (options.hot && previous.length > 0 && merged.length !== freshShown.length) {
      hasEarlier = deps.chat.hasEarlierMessages;
      olderCursor = deps.chat.olderCursor;
    }
    const detachedMessageIds: string[] = [];
    let linked = options.message ? merged.find((known) => known.id === options.message) : undefined;
    if (options.message && !linked && options.deepLink) {
      linked = options.deepLink;
      if (!groupTarget) {
        // The deep-linked Message is prepended ahead of the latest page; the
        // unloaded Messages between them cannot be proven absent.
        detachedMessageIds.push(linked.id);
        merged = prependEarlierMessages(merged, deps.attachCards([linked]));
      }
    }

    const finish = (
      linkedMessage: Message | undefined,
      detached: string[],
      messages: Message[],
    ): { answered: Conversation; merged: Message[] } => {
      const deepThread =
        options.thread ?? (linkedMessage ? (linkedMessage.thread_id ?? linkedMessage.id) : null);
      if (deepThread && groupTarget) {
        const state = {
          ...(history.state ?? {}),
          chat: id,
          nehaOverlay: { kind: "thread", thread: deepThread },
        };
        // The Group entry stays underneath the Thread on a phone, so one Back
        // closes the Thread and returns to the Group instead of the roster.
        if (deps.isMobile()) history.pushState(state, "");
        else history.replaceState(state, "");
      }
      if (data.questions) deps.adoptQuestions(data.questions);
      let newestSeq: string | null = null;
      for (const item of messages) {
        if (item.seq === "optimistic") continue;
        if (newestSeq === null || compareSeq(item.seq, newestSeq) > 0) {
          newestSeq = item.seq;
        }
      }
      const canAutoReadAfterLoad =
        isTabVisible() && (!groupTarget || (deps.isGroupStreamVisible?.() ?? true));
      if (newestSeq !== null) {
        deps.setChatState((draft) => {
          const prev = draft.latestSeqs[answered.id];
          if (!prev || compareSeq(newestSeq, prev) > 0) {
            draft.latestSeqs[answered.id] = newestSeq;
          }
          const prevMain = draft.latestMainSeqs[answered.id];
          if (!prevMain || compareSeq(newestSeq, prevMain) > 0) {
            draft.latestMainSeqs[answered.id] = newestSeq;
          }
        });
        if (canAutoReadAfterLoad) {
          if (!options.optimisticallyRead) {
            deps.captureOpenReadSeq?.(answered.id);
            deps.noteConversationRead(answered.id);
          }
          if (deps.markConversationRead) {
            deps.markConversationRead(answered.id, newestSeq);
          } else {
            deps.setChatState((draft) => {
              draft.unread[answered.id] = false;
            });
          }
        }
      } else if (canAutoReadAfterLoad) {
        const isManualUnread =
          options.wasManualUnread || deps.chat.manualUnread[answered.id] === true;
        if (!options.optimisticallyRead) {
          deps.captureOpenReadSeq?.(answered.id);
          deps.noteConversationRead(answered.id);
          if (deps.markConversationRead) {
            deps.markConversationRead(answered.id);
          } else {
            deps.setChatState((draft) => {
              draft.unread[answered.id] = false;
            });
          }
        }
        if (isManualUnread) {
          deps.setManualUnread?.(answered.id, false);
        }
      }
      deps.seedBackground(answered.id, answered.background);
      const computerChanged = options.computerGeneration !== deps.computerChangeGeneration();
      const freshCards = data.approvals.filter(
        (card): card is Approval => !isAudienceApproval(card),
      );
      const nextActiveChat = groupTarget
        ? null
        : (keepSame(deps.chat.activeChat, answered as Chat) as Chat | null);
      const nextActiveGroup = groupTarget
        ? (keepSame(deps.chat.activeGroup, answered as Group) as Group | null)
        : null;
      const nextBot = groupTarget
        ? null
        : (keepSame(
            deps.chat.activeBot,
            data.bot?.bot ?? deps.chat.activeBot ?? null,
          ) as Bot | null);
      // A BotShow answer that started before an ephemeral Computer notice is
      // older than that notice. Leave the snapshot empty until calibration
      // rereads it rather than committing the stale answer.
      const freshComputer = computerChanged
        ? null
        : data.bot !== null
          ? data.bot.computer
          : (deps.chat.activeComputer ?? null);
      const nextComputer = keepSame(deps.chat.activeComputer, freshComputer);
      deps.updateChat({
        activeChat: nextActiveChat,
        activeGroup: nextActiveGroup,
        messages,
        hasEarlierMessages: hasEarlier,
        olderCursor,
        detachedMessageIds: detached,
        loadingEarlierMessages: false,
        approvals: !groupTarget ? mergeApprovals(freshCards, deps.chat.approvals) : [],
        activeBot: nextBot,
        activeComputer: nextComputer,
      });
      rememberApprovalSeqs(deps.setChatState, freshCards);
      if (computerChanged) void deps.refreshOpenComputers();
      deps.applyApprovalEvents();
      deps.applyRequestEvents();
      if (groupTarget) {
        deps.setChatState((draft) => {
          draft.groupApprovals[answered.id] = mergeGroupApprovals(
            data.approvals,
            draft.groupApprovals[answered.id] ?? [],
          );
          const listed = draft.groups.find((known) => known.id === answered.id);
          draft.groups = listed
            ? draft.groups.map((known) =>
                known.id === answered.id
                  ? sameJson(known, answered)
                    ? known
                    : (answered as Group)
                  : known,
              )
            : [...draft.groups, answered as Group];
        });
      }
      if (data.vault) {
        adoptChatCredentials(deps.setChatState, data.vault.requests);
        deps.applyRequestEvents();
      }
      const focusPending = deps.focus === undefined || deps.focus() === options.focus;
      if (options.focus && focusPending) {
        deps.setFocus(null);
        deps.setFocus(options.focus);
      }
      const messagePending =
        deps.focusMessage === undefined || deps.focusMessage() === options.message;
      if (options.message && messagePending) {
        deps.setFocusMessage(null);
        deps.setFocusMessage(options.message);
      }
      if (
        !groupTarget &&
        answered.active_run !== null &&
        !deps.isSubagentRun(answered.active_run)
      ) {
        deps.noteRun(answered.active_run, answered.id, answered.bot);
        setWait(deps.setChatState, answered.active_run, answered.waiting ?? null);
      } else if (groupTarget) {
        for (const summary of answered.active_runs) {
          deps.noteRun(summary.run, answered.id, summary.bot);
          if (summary.thread_id) deps.setThread?.(summary.run, summary.thread_id);
          deps.holdChatRun(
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
      mergeFiles(deps.setChatState, data.files);
      return { answered, merged: messages };
    };

    return finish(linked, detachedMessageIds, merged);
  }

  async function restoreAndFinish(
    answered: Conversation,
    merged: Message[],
    generation: number,
  ): Promise<void> {
    const restored =
      !isGroup(answered) && answered.bot_usable === false
        ? true
        : await deps.restoreRun(answered, merged, generation);
    if (!restored && deps.isCurrentChat(answered, generation)) {
      // The Space named another Run while the first answer was in flight.
      // Read the current projection instead of revealing a stream whose
      // Activity was cleared or still belongs to the superseded Run.
      const current = deps.activeConversation();
      if (current) await deps.refreshActive(current, generation);
      await deps.settleCurrentRun(generation);
    }
  }

  function silentlyCacheRead(
    conversation: Conversation,
    data: ConversationReadResult,
    token: ConversationCacheToken,
    computerGeneration: number,
  ): void {
    // A live patch or record gap landed after this fetch started: the older
    // response must not overwrite newer cached state or clear its dirty mark.
    if (!deps.cache.isCurrent(token) || deps.cache.hasNewerMutations(token)) return;
    const id = conversation.id;
    const existing = deps.cache.get(id);
    const groupTarget = isGroup(conversation);
    const freshMessages = data.messages;
    const merged = existing
      ? mergeRefreshedMessages(existing.messages, freshMessages, data.hasMore)
      : freshMessages;
    let hasEarlierMessages = data.hasMore;
    let olderCursor = data.olderCursor;
    if (existing && merged.length !== freshMessages.length) {
      hasEarlierMessages = existing.hasEarlierMessages;
      olderCursor = existing.olderCursor;
    }
    const freshCards = data.approvals.filter((card): card is Approval => !isAudienceApproval(card));
    const approvals = groupTarget ? [] : mergeApprovals(freshCards, existing?.approvals ?? []);
    const credentials = data.vault
      ? mergeCredentials(data.vault.requests, existing?.credentials ?? [])
      : (existing?.credentials ?? []);
    const baseConversation = existing?.conversation ?? conversation;
    const mergedConversation = { ...baseConversation, ...data.answered } as Conversation;
    const cachedActivity = existing
      ? cachedActivityState(mergedConversation, existing)
      : { activity: null, stoppedActivity: null };
    const generation = deps.computerChangeGeneration();
    const computer =
      generation === computerGeneration ? (data.bot?.computer ?? existing?.computer ?? null) : null;
    const bot = data.bot?.bot ?? existing?.bot ?? null;
    deps.cache.commit(id, token, {
      kind: groupTarget ? "group" : "chat",
      conversation: mergedConversation,
      messages: merged,
      hasEarlierMessages,
      olderCursor,
      files: indexFiles(data.files),
      approvals,
      credentials,
      bot,
      computer,
      computerGeneration: generation,
      activity: cachedActivity.activity,
      stoppedActivity: cachedActivity.stoppedActivity,
    });
  }

  function evictActiveConversation(conversation: Conversation, reason?: unknown): void {
    const id = conversation.id;
    if (deps.activeId() !== id) {
      deps.cache.evict(id);
      deps.evictThreadCache?.(id);
      return;
    }
    const groupTarget = isGroup(conversation);
    deps.cache.evict(id);
    deps.evictThreadCache?.(id);
    deps.dropFollowed();
    deps.clearActivities();
    deps.clearUsage();
    deps.forgetChat(id);
    deps.setChatState((draft) => {
      for (const [questionId, question] of Object.entries(draft.questions)) {
        if (question.chat === id) delete draft.questions[questionId];
      }
      for (const [approvalId, approval] of Object.entries(draft.pending)) {
        if (approval.chat === id) delete draft.pending[approvalId];
      }
      for (const [requestId, request] of Object.entries(draft.requests)) {
        if (request.chat === id) delete draft.requests[requestId];
      }
      if (groupTarget) delete draft.groupApprovals[id];
    });
    deps.updateChat({
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
      detachedMessageIds: [],
      loadingEarlierMessages: false,
      files: {},
      approvals: [],
      credentials: [],
      activeBot: null,
      activeComputer: null,
      submitting: false,
      queue: null,
      deciding: null,
      answering: null,
      ...conversationLoadPatch("failed", false),
      conversationRefreshFailed: false,
    });
    if (reason !== undefined) deps.updateShell({ error: reason });
    void deps.refreshBots();
    void deps.refreshGroups?.();
  }

  async function refreshHot(
    conversation: Conversation,
    focus: string | null | undefined,
    message: string | null | undefined,
    thread: string | null | undefined,
    generation: number,
    computerGeneration: number,
    session: number,
    token: ConversationCacheToken,
    wasManualUnread: boolean,
    optimisticallyRead: boolean,
  ): Promise<void> {
    try {
      const data = await fetchConversation(conversation);
      if (deps.epochs.session() !== session) return;
      if (generation !== deps.epochs.run()) {
        if (deps.cache.isCurrent(token)) {
          silentlyCacheRead(conversation, data, token, computerGeneration);
        }
        return;
      }
      if (!deps.cache.isCurrent(token)) {
        if (deps.cache.isInvalidated(token)) evictActiveConversation(conversation);
        return;
      }
      const applied = applyConversationRead(conversation, data, {
        hot: true,
        focus,
        message,
        thread,
        wasManualUnread,
        optimisticallyRead,
        computerGeneration,
      });
      if (applied === null) return;
      await restoreAndFinish(applied.answered, applied.merged, generation);
      if (deps.epochs.session() !== session) return;
      if (generation !== deps.epochs.run()) {
        deps.cache.markDirty(conversation.id);
        return;
      }
      deps.updateChat({
        ...conversationLoadPatch("ready", false),
        conversationRefreshFailed: false,
      });
      deps.cache.commit(conversation.id, token, captureSnapshot(applied.answered));
    } catch (reason) {
      if (deps.epochs.session() !== session) return;
      if (generation !== deps.epochs.run()) {
        deps.cache.markDirty(conversation.id);
        return;
      }
      if (isAccessLost(reason)) {
        evictActiveConversation(conversation, reason);
        return;
      }
      if (!deps.cache.isCurrent(token)) {
        if (deps.cache.isInvalidated(token)) evictActiveConversation(conversation);
        return;
      }
      deps.cache.markDirty(conversation.id);
      deps.updateChat({
        ...conversationLoadPatch("ready", false),
        conversationRefreshFailed: true,
      });
    }
  }

  function saveLeavingConversation(conversation: Conversation): void {
    if (deps.chat.conversationLoadState !== "ready" || deps.isBoardConversation(conversation.id)) {
      return;
    }
    deps.cache.save(conversation.id, captureSnapshot(conversation));
    if (deps.chat.submitting || deps.chat.conversationRefreshFailed) {
      deps.cache.markDirty(conversation.id);
    }
  }

  async function selectConversation(
    conversation: Conversation,
    focus?: string | null,
    message?: string | null,
    thread?: string | null,
  ) {
    const id = conversation.id;
    const groupTarget = isGroup(conversation);
    const previous = deps.activeConversation();
    // Re-selecting the Conversation already ready on screen is a no-op: it
    // must not clear the stream, flash loading, or repeat its reads. A 1:1 Chat
    // still clears the unread mark a live reply may have raised while another
    // surface covered it, and a failed background refresh may retry.
    if (
      previous?.id === id &&
      deps.chat.conversationLoadState === "ready" &&
      !focus &&
      !message &&
      !thread &&
      !deps.chat.conversationRefreshFailed
    ) {
      if (!groupTarget) beginOptimisticRead(conversation);
      return;
    }
    let generation = -1;
    let outcome: "ready" | "failed" | null = null;
    let committed = false;
    let hot = false;
    let token: ConversationCacheToken | null = null;
    const session = deps.epochs.session();
    try {
      // The generation changes first, so even a throw in the synchronous reset
      // below belongs to this selection and still settles its load state.
      deps.epochs.bumpRun();
      generation = deps.epochs.run();
      if (previous !== null) saveLeavingConversation(previous);
      // The Chat on screen keeps its view (and its apps' frames) until they close.
      deps.resetGroupStreamVisible?.();
      deps.handOffChat(id);
      deps.epochs.bumpNavigation();
      const computerGeneration = deps.computerChangeGeneration();
      deps.dropFollowed();
      deps.clearActivities();
      deps.clearUsage();
      // The reader left the Chat that was open: no read of it is on its way, so
      // what the page kept live for it retires before the new Chat's read lands.
      if (previous !== null) deps.forgetChat(previous.id);
      const wasManualUnread = deps.chat.manualUnread[id] === true;
      const candidate = deps.cache.get(id);
      const staleEmpty =
        candidate !== undefined &&
        candidate.messages.length === 0 &&
        hasKnownMessages(deps.chat, id);
      if (
        candidate !== undefined &&
        (staleEmpty || candidate.kind !== (groupTarget ? "group" : "chat"))
      ) {
        deps.cache.evict(id);
      }
      const cached =
        candidate !== undefined &&
        !staleEmpty &&
        candidate.kind === (groupTarget ? "group" : "chat")
          ? candidate
          : undefined;
      let target: Conversation;
      if (cached !== undefined) {
        // Path 2: a cached Conversation hydrates synchronously and revalidates
        // silently behind its visible Messages.
        hot = true;
        const hydrated = hydrateConversation(conversation, cached);
        target = hydrated.conversation;
        deps.updateChat({
          activeChat: isGroup(target) ? null : target,
          activeGroup: isGroup(target) ? target : null,
          messages: cached.messages,
          hasEarlierMessages: cached.hasEarlierMessages,
          olderCursor: cached.olderCursor,
          detachedMessageIds: [],
          loadingEarlierMessages: false,
          files: cached.files,
          approvals: hydrated.approvals,
          groupApprovals: deps.chat.groupApprovals,
          credentials: hydrated.credentials,
          activeBot: hydrated.bot,
          activeComputer: hydrated.computer,
          submitting: false,
          queue: null,
          deciding: null,
          answering: null,
          ...conversationLoadPatch("ready", true),
          conversationRefreshFailed: false,
        });
        committed = true;
        deps.restoreActivitySnapshot(hydrated.activity, hydrated.stoppedActivity);
        if (hydrated.followedRun !== null) {
          deps.followCachedRun(
            hydrated.followedRun,
            hydrated.followedStep,
            hydrated.activity?.startedAt ?? null,
          );
        }
        deps.updateShell({ error: null });
        if (isGroup(target) || deps.isBoardConversation(id)) {
          void deps.refreshComputers();
        }
      } else {
        // Path 3: a cold open prefills what the workspace lists already know and
        // shows the calm loading state until the first read lands.
        const prefill = prefillBotFor(conversation);
        const group = groupTarget ? conversation : null;
        const chat = groupTarget ? null : conversation;
        target = conversation;
        deps.updateChat({
          activeChat: chat,
          activeGroup: group,
          messages: [],
          hasEarlierMessages: false,
          olderCursor: null,
          detachedMessageIds: [],
          loadingEarlierMessages: false,
          files: {},
          approvals: [],
          groupApprovals: deps.chat.groupApprovals,
          credentials: [],
          activeBot: prefill.bot,
          activeComputer: prefill.computer,
          submitting: false,
          queue: null,
          deciding: null,
          answering: null,
          ...conversationLoadPatch("loading"),
          conversationRefreshFailed: false,
        });
        deps.updateShell({ error: null });
        if (isGroup(conversation) || deps.isBoardConversation(id)) {
          void deps.refreshComputers();
        }
      }
      deps.setFocus(focus ?? null);
      deps.setFocusMessage(message ?? null);
      const optimisticallyRead = beginOptimisticRead(target);
      deps.finishInitialOpen();
      token = deps.cache.beginFetch(id);
      const requestConversation = hot ? target : conversation;
      const data = await fetchConversation(requestConversation);
      if (deps.epochs.session() !== session) return;
      if (generation !== deps.epochs.run()) {
        if (deps.cache.isCurrent(token)) {
          silentlyCacheRead(requestConversation, data, token, computerGeneration);
        }
        return;
      }
      if (!deps.cache.isCurrent(token)) {
        if (deps.cache.isInvalidated(token)) {
          evictActiveConversation(requestConversation);
          outcome = "failed";
        }
        return;
      }
      let deepLink: Message | undefined;
      if (
        message &&
        !deps.chat.messages.some((known) => known.id === message) &&
        !data.messages.some((known) => known.id === message)
      ) {
        try {
          const raw = isGroup(requestConversation)
            ? await deps.commands.command("conversation_read", {
                conversation: id,
                message,
              })
            : await deps.commands.command("chat_read", { chat: id, message });
          if (deps.epochs.session() !== session) return;
          if (generation !== deps.epochs.run()) return;
          deepLink = unpackMessagePage(raw).messages.find((known) => known.id === message);
        } catch {
          // A missing deep-link target falls through cleanly without blocking the Conversation.
        }
      }
      const applied = applyConversationRead(requestConversation, data, {
        hot,
        focus,
        message,
        thread,
        deepLink,
        wasManualUnread,
        optimisticallyRead,
        computerGeneration,
      });
      if (applied === null) return;
      committed = true;
      await restoreAndFinish(applied.answered, applied.merged, generation);
      if (deps.epochs.session() !== session) return;
      if (generation !== deps.epochs.run()) {
        deps.cache.markDirty(id);
        return;
      }
      deps.updateChat({
        ...conversationLoadPatch("ready"),
        conversationRefreshFailed: false,
      });
      deps.cache.commit(id, token, captureSnapshot(applied.answered));
      outcome = "ready";
    } catch (reason) {
      if (deps.epochs.session() !== session) return;
      if (generation !== -1 && generation !== deps.epochs.run()) {
        if (hot) deps.cache.markDirty(id);
        return;
      }
      if (hot) {
        if (isAccessLost(reason)) {
          evictActiveConversation(conversation, reason);
          outcome = "failed";
          return;
        }
        if (token !== null && !deps.cache.isCurrent(token)) {
          if (deps.cache.isInvalidated(token)) {
            evictActiveConversation(conversation);
            outcome = "failed";
          }
          return;
        }
        deps.cache.markDirty(id);
        deps.updateChat({
          ...conversationLoadPatch("ready"),
          conversationRefreshFailed: true,
        });
        outcome = "ready";
        return;
      }
      if (generation !== -1 && generation === deps.epochs.run()) {
        outcome = committed ? "ready" : "failed";
        deps.updateShell({ error: reason });
      }
    } finally {
      // The latest selection always settles its own load state, even when its
      // active Conversation was changed underneath it; an older generation
      // leaves the newer selection's state alone.
      if (
        generation !== -1 &&
        generation === deps.epochs.run() &&
        deps.epochs.session() === session &&
        outcome !== null
      ) {
        deps.updateChat(conversationLoadPatch(outcome));
      }
    }
  }

  async function retryConversationRefresh(): Promise<void> {
    const conversation = deps.activeConversation();
    if (conversation === null) return;
    if (deps.chat.conversationLoadState !== "ready" || deps.chat.conversationRevalidating) return;
    deps.reconnectNow?.();
    const generation = deps.epochs.run();
    const session = deps.epochs.session();
    const computerGeneration = deps.computerChangeGeneration();
    const wasManualUnread = deps.chat.manualUnread[conversation.id] === true;
    const token = deps.cache.beginFetch(conversation.id);
    deps.updateChat({
      ...conversationLoadPatch("ready", true),
      conversationRefreshFailed: false,
    });
    await refreshHot(
      conversation,
      null,
      null,
      null,
      generation,
      computerGeneration,
      session,
      token,
      wasManualUnread,
      false,
    );
  }

  function selectChat(chat: Chat, focus?: string | null, message?: string | null) {
    return selectConversation(chat, focus, message);
  }

  function selectGroup(group: Group, focus?: string | null, message?: string | null) {
    deps.setView("chats");
    deps.remember({
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
    });
    return selectConversation(group, focus, message);
  }

  // A source outside the last page is a detached Message, just like a deep
  // link. Leave the paging cursor and the rest of the loaded stream alone.
  async function readQuoteSource(chatId: string, message: string): Promise<void> {
    const chat = deps.chat.activeChat;
    if (!chat || chat.id !== chatId || chat.bot_usable === false || deps.chat.activeGroup) return;
    const generation = deps.epochs.run();
    try {
      const raw = await deps.commands.command("chat_read", { chat: chatId, message });
      if (!deps.isCurrentChat(chat, generation) || deps.chat.activeChat?.bot_usable === false)
        return;
      const found = unpackMessagePage(raw).messages.find((item) => item.id === message);
      if (
        found?.chat !== chatId ||
        found.author.kind !== "bot" ||
        found.author.id !== chat.bot ||
        found.card ||
        !found.text ||
        deps.chat.messages.some((item) => item.id === message)
      )
        return;
      deps.updateChat({
        messages: prependEarlierMessages(deps.chat.messages, [found]),
        detachedMessageIds: [...deps.chat.detachedMessageIds, message],
      });
    } catch {
      // The timeline reports an unavailable origin inline beside the draft.
    }
  }

  async function loadEarlierMessages(): Promise<boolean> {
    const conversation = deps.activeConversation();
    const cursor = deps.chat.olderCursor;
    if (
      !conversation ||
      !cursor ||
      !deps.chat.hasEarlierMessages ||
      deps.chat.loadingEarlierMessages
    ) {
      return false;
    }
    const generation = deps.epochs.run();
    deps.updateChat({ loadingEarlierMessages: true });
    try {
      const raw = isGroup(conversation)
        ? await deps.commands.command("conversation_read", {
            conversation: conversation.id,
            roots_only: true,
            before_seq: cursor,
            limit: 50,
          })
        : await deps.commands.command("chat_read", {
            chat: conversation.id,
            before_seq: cursor,
            limit: 50,
          });
      if (!deps.isCurrentChat(conversation, generation)) return false;
      const page = unpackMessagePage(raw);
      const earlier = deps.attachCards(page.messages);
      if (isGroup(conversation)) deps.noteThreads(earlier);
      deps.updateChat({
        messages: prependEarlierMessages(deps.chat.messages, earlier),
        hasEarlierMessages: page.has_more,
        olderCursor: page.older_cursor ?? null,
        loadingEarlierMessages: false,
      });
      return earlier.length > 0;
    } catch (reason) {
      if (deps.isCurrentChat(conversation, generation)) {
        deps.updateChat({ loadingEarlierMessages: false });
        deps.updateShell({ error: reason });
      }
      return false;
    }
  }

  function clearActiveConversation() {
    const current = deps.activeConversation();
    deps.resetGroupStreamVisible?.();
    deps.handOffChat(null);
    deps.epochs.bumpRun();
    deps.dropFollowed();
    deps.clearActivities();
    if (current) deps.forgetChat(current.id);
    deps.updateChat({
      activeChat: null,
      activeGroup: null,
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
      detachedMessageIds: [],
      loadingEarlierMessages: false,
      files: {},
      approvals: [],
      credentials: [],
      activeBot: null,
      activeComputer: null,
      submitting: false,
      queue: null,
      deciding: null,
      answering: null,
      ...conversationLoadPatch("idle", false),
      conversationRefreshFailed: false,
    });
  }

  function retireActiveChat() {
    // The deleted or no-longer-readable Conversation leaves the cache too, so
    // a later switch cannot resurrect it from a snapshot.
    const current = deps.activeConversation();
    if (current) {
      deps.cache.evict(current.id);
      deps.evictThreadCache?.(current.id);
    }
    clearActiveConversation();
  }

  function backToList() {
    // Leaving to the list is a normal switch: keep the snapshot so returning
    // hydrates without a loading flash. Only destructive paths evict.
    const current = deps.activeConversation();
    if (current) saveLeavingConversation(current);
    deps.epochs.bumpNavigation();
    clearActiveConversation();
    deps.updateShell({ error: null });
  }

  function closeChat() {
    if (deps.isMobile() && deps.screenOf(history.state).chat !== null) {
      history.back();
      return;
    }
    backToList();
  }
  return {
    openBotChat,
    selectConversation,
    selectChat,
    selectGroup,
    retryConversationRefresh,
    loadEarlierMessages,
    readQuoteSource,
    retireActiveChat,
    backToList,
    closeChat,
  };
}
