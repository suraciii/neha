// The record fold: one event, the projection it changes, and the read it asks
// for. Every branch runs against the owner object that holds its state; the
// fold itself owns no state and makes no read on its own.
import type { Bot, Message, OutgoingDraftValues, RecordEvent, RunWait } from "@/shared/api";
import {
  approvalAudience,
  approvalRequested,
  cardSummary,
  isAudienceApproval,
  readOutgoingDraftValues,
  readQuestionInput,
} from "@/shared/lib/chat";
import { revokedBoardIdForViewer } from "@/shared/lib/domain";
import { webActionSources, webActivitiesOf } from "@/shared/lib/tools";
import { usageFrom } from "@/shared/lib/usage";
import { liveActionResultHint, liveActionSummary, processSessionFromOutput } from "./actionIntent";
import { readCard } from "./cards";
import { vaultRequested } from "./credentials";
import { applyGroupBoardEvent } from "./groupEvents";
import { previewableCard, readAutomation, readHandoff } from "./messages";
import { notifyNextPromptRunFinished } from "./nextPrompt";
import { isPageEvent } from "./pages";
import { questionDecision, questionRequested } from "./questions";
import {
  applyLiveMessageUnread,
  applyLocalThreadRead,
  isSoloOwnerGroup,
  isTabVisible,
  maxSeq,
} from "./readState";
import type { RecordHost } from "./recordHost";
import {
  actionOf,
  actionStatusOf,
  outcomeFrom,
  planEntriesOf,
  serverOf,
  stepOf,
  toolOf,
} from "./runs";
import { screenIntentOf } from "./screenIntent";
import { newestRequestRun } from "./selectors";
import type { SpacePolicyState } from "./store";
import {
  expireApproval,
  expireQuestion,
  expireRequest,
  forgetAttention,
  forgetRunAttention,
  markUnread,
  decideQuestion as recordQuestion,
  rememberAttention,
  rememberRequest,
  setPreview,
  setWait,
  showApproval,
  showCredential,
  showQuestion,
} from "./store";

// Whether the signed-in account may still read a Bot after an access change.
function botReadableBy(host: RecordHost, botId: string, access: unknown): boolean {
  const accountId = host.accountId();
  const owner =
    host.chat.bots?.find((known) => known.id === botId)?.owner ??
    host.chat.chats?.find((known) => known.bot === botId)?.owner ??
    null;
  if (owner !== null && owner === accountId) return true;
  if (typeof access !== "object" || access === null) return false;
  const kind = (access as { kind?: unknown }).kind;
  if (kind === "everyone") return true;
  if (kind === "named" && accountId !== null) {
    const users = (access as { users?: unknown }).users;
    return Array.isArray(users) && users.includes(accountId);
  }
  return false;
}

// Every Chat the workspace list places with a Bot, so a deleted or revoked
// Bot blocks a late write even for a Conversation that is not cached yet.
function chatIdsOfBot(host: RecordHost, botId: string): string[] {
  return (host.chat.chats ?? []).filter((known) => known.bot === botId).map((known) => known.id);
}

function selfMember(host: RecordHost, member: unknown): boolean {
  if (typeof member !== "object" || member === null) return false;
  const value = member as { kind?: unknown; id?: unknown };
  return value.kind === "user" && value.id === host.accountId();
}

// A Group's `everyone` grant removal only removes this reader's access when no
// explicit membership or ownership still keeps the Group readable.
function staysReadableAfterEveryoneRevoked(host: RecordHost, groupId: string): boolean {
  const group =
    host.chat.groups.find((known) => known.id === groupId) ??
    (host.chat.activeGroup?.id === groupId ? host.chat.activeGroup : undefined);
  if (!group) return false;
  if (group.owner === host.accountId()) return true;
  return group.members.some((known) => selfMember(host, known.member));
}

// The Thread a live Message belongs to: its explicit Thread, its replied-to
// Message's Thread, or the Message itself as a Thread root.
function eventThreadId(host: RecordHost, event: RecordEvent): string | null {
  const data = event.data as Record<string, unknown>;
  const direct =
    (typeof data.thread_id === "string" ? data.thread_id : null) ??
    (typeof data.thread === "string" ? data.thread : null);
  if (direct !== null) return direct;
  const replyTo = typeof data.reply_to === "string" ? data.reply_to : null;
  if (replyTo !== null) return host.registry.threadOfMessage?.(replyTo) ?? replyTo;
  const run = typeof data.run === "string" ? data.run : null;
  const fromRun = run ? host.registry.threadOf(run) : undefined;
  if (fromRun) return fromRun;
  return typeof data.message === "string" ? data.message : null;
}

function liveMessageOfEvent(host: RecordHost, event: RecordEvent, chat: string): Message | null {
  const data = event.data as Record<string, unknown>;
  const text = typeof data.text === "string" ? data.text : "";
  const carried = typeof data.file === "string" ? data.file : null;
  const listedFiles = Array.isArray(data.files)
    ? data.files.filter((value): value is string => typeof value === "string")
    : [];
  const carriedFiles =
    carried === null ? listedFiles : [carried, ...listedFiles.filter((file) => file !== carried)];
  const card = readCard(data.card);
  const id = typeof data.message === "string" ? data.message : null;
  if (id === null || (text === "" && carriedFiles.length === 0 && card === null)) return null;
  const run = typeof data.run === "string" ? data.run : null;
  const runs = Array.isArray(data.runs)
    ? data.runs.filter((value): value is string => typeof value === "string")
    : run
      ? [run]
      : [];
  const replyTo = typeof data.reply_to === "string" ? data.reply_to : null;
  const thread = eventThreadId(host, event) ?? id;
  const handoff = readHandoff(data.handoff);
  const automation = readAutomation(data.automation);
  const sourceChannel =
    data.source_channel === "weixin" || data.source_channel === "telegram"
      ? data.source_channel
      : undefined;
  return {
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
    reply_to: replyTo,
    thread_id: thread,
    ...(handoff ? { handoff } : {}),
    ...(automation ? { automation } : {}),
    ...(sourceChannel ? { source_channel: sourceChannel } : {}),
    file: carried,
    ...(carriedFiles.length > 0 ? { files: carriedFiles } : {}),
    ...(card ? { card } : {}),
  };
}

// Applies a cache invalidation or terminal patch to an inactive Conversation.
function patchInactiveCache(
  host: RecordHost,
  conversation: string | null | undefined,
  action?: (cache: NonNullable<RecordHost["cache"]>, id: string) => void,
): void {
  if (!conversation || conversation === (host.activeId?.() ?? null)) return;
  if (host.isBoardConversation?.(conversation) === true) return;
  const cache = host.cache;
  if (!cache) return;
  cache.markDirty(conversation);
  action?.(cache, conversation);
}

function approvalRunOf(
  host: RecordHost,
  approvalId: string,
  conversation?: string | null,
): string | null {
  const pendingRun = host.chat.pending[approvalId]?.run;
  if (pendingRun) return pendingRun;
  const buckets = conversation
    ? [host.chat.groupApprovals[conversation] ?? []]
    : Object.values(host.chat.groupApprovals);
  for (const cards of buckets) {
    const match = cards.find((card) => card.approval === approvalId);
    if (match && !isAudienceApproval(match) && match.run) return match.run;
  }
  return null;
}

function foldBoardMessageUnread(
  host: RecordHost,
  event: Extract<RecordEvent, { kind: "neha.message.added" }>,
  chat: string,
): void {
  const data = event.data as Record<string, unknown>;
  const run = typeof data.run === "string" ? data.run : null;
  if (data.quiet === true || (run !== null && host.run.isQuiet(run))) return;
  if (run) {
    host.registry.noteRun(run, chat, event.author.kind === "bot" ? event.author.id : null);
  }
  if (event.seq && event.seq !== "optimistic") {
    host.setChatState((draft) => {
      draft.latestSeqs[chat] = maxSeq(draft.latestSeqs[chat], event.seq);
    });
  }
  const text = typeof event.data.text === "string" ? event.data.text : "";
  const carried = typeof event.data.file === "string" ? event.data.file : null;
  const listedFiles = Array.isArray(event.data.files)
    ? event.data.files.filter((value): value is string => typeof value === "string")
    : [];
  const carriedFiles =
    carried === null ? listedFiles : [carried, ...listedFiles.filter((file) => file !== carried)];
  const card = readCard(event.data.card);
  const id = typeof event.data.message === "string" ? event.data.message : null;
  const replyTo = typeof event.data.reply_to === "string" ? event.data.reply_to : null;
  const threadId =
    (typeof data.thread_id === "string" ? data.thread_id : null) ??
    (typeof data.thread === "string" ? data.thread : null) ??
    (replyTo ? host.registry.threadOfMessage?.(replyTo) : undefined) ??
    (run ? host.registry.threadOf(run) : undefined);
  const resolvedThreadId = threadId ?? replyTo ?? id ?? undefined;
  const accountId = host.accountId();
  const ownMessage = event.author.kind === "user" && event.author.id === accountId;
  if (ownMessage) {
    if (resolvedThreadId) host.noteParticipatedThread?.(chat, resolvedThreadId);
    return;
  }
  const visibleForUnread =
    text.trim() !== "" || carriedFiles.length > 0 || (card !== null && previewableCard(card));
  if (!visibleForUnread) return;
  const viewingBoardThread =
    isTabVisible() &&
    host.view() === "board" &&
    resolvedThreadId !== undefined &&
    host.activeThreadId?.() === resolvedThreadId;
  if (viewingBoardThread) return;
  const mentions = Array.isArray(event.data.mentions)
    ? event.data.mentions.filter((value): value is string => typeof value === "string")
    : [];
  const mentionedSelf = accountId !== null && mentions.includes(accountId);
  const actingSelf = accountId !== null && event.acting === accountId;
  const soloOwner = host.isSoloOwnerContainer?.(chat) ?? false;
  const participatesInThread =
    resolvedThreadId !== undefined &&
    (host.participatesInThread?.(chat, resolvedThreadId) === true ||
      host.chat.unreadThreads[chat]?.[resolvedThreadId] !== undefined);
  if (resolvedThreadId && (soloOwner || participatesInThread || mentionedSelf || actingSelf)) {
    applyLiveMessageUnread(host.setChatState, {
      conversation: chat,
      isGroup: true,
      soloOwnerGroup: soloOwner,
      isThreadReply: true,
      threadId: resolvedThreadId,
      participatesInThread,
      mentionedSelf,
      actingSelf,
      author: event.author,
      text: text.trim() === "" ? cardSummary(card) : text,
      file: carriedFiles.length > 0,
      card: card !== null,
      at: event.at,
      seq: event.seq,
      viewingMain: false,
      viewingThread: false,
    });
  } else if (!host.hasCompleteParticipatedThreads?.()) {
    host.scheduleReadStateRefresh?.();
  }
}

export function handleRecordEvent(
  host: RecordHost,
  event: RecordEvent,
  options?: { historical?: boolean },
): void {
  if (host.notifications.applyEvent(event, options)) {
    if (event.kind === "neha.notification.muted") host.scheduler.queueAttentionRefresh?.();
    return;
  }
  host.desktop.notify(event);
  // A summon arrives or leaves for this User: the Space's attention list owns
  // the count in the title and Dock, so the page reads it again.
  if (event.kind === "neha.summon.added" || event.kind === "neha.summon.dismissed") {
    if (event.kind === "neha.summon.dismissed") {
      // A shared Group broadcasts the dismissal to every member, but the
      // Space stores dismissals per account. Only the dismissing account may
      // treat the summon as handled locally.
      const user = typeof event.data.user === "string" ? event.data.user : null;
      if (user === null || user !== host.accountId()) return;
      const summon = typeof event.data.summon === "string" ? event.data.summon : null;
      const message =
        summon === null
          ? null
          : (host.chat.attentionSummons?.find((item) => item.summon === summon)?.message ?? null);
      if (message !== null) {
        host.setChatState((draft) => {
          draft.handledSummons[message] = true;
        });
      }
    }
    host.scheduler.queueAttentionRefresh();
    return;
  }
  // Every Vault event can add, answer, or clear a credential wait.
  if (event.kind.startsWith("neha.vault.")) host.scheduler.queueAttentionRefresh?.();
  if (
    event.kind.startsWith("neha.run.") ||
    event.kind === "neha.work_plan.updated" ||
    event.kind.startsWith("neha.approval.") ||
    event.kind.startsWith("neha.question.") ||
    event.kind.startsWith("neha.vault.") ||
    event.kind.startsWith("neha.credential.") ||
    event.kind.startsWith("neha.computer.")
  ) {
    host.setRunEvents?.((count) => count + 1);
  }
  // A Computer notice can change a cached Conversation's Computer snapshot:
  // move the generation so hydration drops the older Computer record.
  if (event.kind.startsWith("neha.computer.")) host.noteComputerChanged?.();
  // Another client changed this User's sending preference: the composer
  // reads the change without waiting for a Settings visit.
  if (event.kind === "neha.user.in_flight_mode") {
    const user = typeof event.data.user === "string" ? event.data.user : null;
    const mode = event.data.in_flight_mode;
    if (user === host.accountId() && (mode === "steer" || mode === "queue")) {
      host.updateSettings({ inFlightMode: mode });
    }
    return;
  }
  // Another client changed how often this User's Bots ask.
  if (event.kind === "neha.user.approval_mode") {
    const user = typeof event.data.user === "string" ? event.data.user : null;
    const mode = event.data.approval_mode;
    if (
      user === host.accountId() &&
      (mode === "standard" || mode === "never_ask" || mode === "auto")
    ) {
      host.updateSettings({ approvalMode: mode });
    }
    return;
  }
  // The Space's review Model belongs to the Space's Approvals settings: a
  // change another client made reads the preferences again so the open
  // Approvals section names the Model that will really review.
  if (event.kind === "neha.space.review_model") {
    host.refreshApprovalPreferences();
    return;
  }
  // A User or Space experimental feature changed on another tab or by an Admin.
  if (event.kind === "neha.labs.set") {
    host.refreshFeatureFlags();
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

  const chat = "chat" in event.data && typeof event.data.chat === "string" ? event.data.chat : null;
  const eventRun =
    "run" in event.data && typeof event.data.run === "string" ? event.data.run : null;
  const groupId =
    "group" in event.data && typeof event.data.group === "string" ? event.data.group : null;
  // A Message in a Conversation that holds an active summon can settle it
  // (auto-dismiss, User reply, same-Bot advance): read the Space's attention
  // list again so the title and Dock count follow without a reload. This
  // precedes the Board and Group branches so their Messages trigger it too.
  if (
    event.kind === "neha.message.added" &&
    chat !== null &&
    host.chat.attentionSummons?.some((item) => item.conversation === chat) === true
  ) {
    host.scheduler.queueAttentionRefresh();
  }
  // Run events change a cached Conversation's Run projection and activity:
  // mark the inactive cache dirty and retire an activity a finished Run owned.
  if (event.kind.startsWith("neha.run.")) {
    // The Acting User is a Run-level fact the first Run event names, so it is
    // kept before any Run branch reads the Run or builds its stopped row.
    if (eventRun !== null) host.registry.noteActing?.(eventRun, event.acting);
    const owner = chat ?? (eventRun ? host.registry.chatOf(eventRun) : null) ?? null;
    if (
      owner !== null &&
      owner !== (host.activeId?.() ?? null) &&
      host.isBoardConversation?.(owner) !== true
    ) {
      host.cache?.markDirty(owner);
      if (event.kind === "neha.run.finished" && eventRun) {
        host.cache?.clearFinishedActivity(owner, eventRun);
      }
    }
  }
  // Work progress persists on a Chat or Thread surface. Until the work-progress
  // UI replaces the per-Run plan card, feed the event into the existing plan
  // projection: a Run write updates the active Run, and a surface clear with no
  // Run drops that surface's cached plans.
  if (event.kind === "neha.work_plan.updated") {
    if (eventRun !== null) {
      host.registry.noteActing?.(eventRun, event.acting);
      host.run.settleRacedWait(eventRun);
    }
    const owner = chat ?? (eventRun ? host.registry.chatOf(eventRun) : null) ?? null;
    if (
      owner !== null &&
      owner !== (host.activeId?.() ?? null) &&
      host.isBoardConversation?.(owner) !== true
    ) {
      host.cache?.markDirty(owner);
    }
    const entries = planEntriesOf(event.data);
    if (entries === null) return;
    if (eventRun === null) {
      const thread = typeof event.data.thread === "string" ? event.data.thread : null;
      if (chat !== null) host.activity.clearChatPlan(chat, thread);
      return;
    }
    if (host.registry.isSubagent(eventRun) || host.run.isQuiet(eventRun)) return;
    if (chat === null || chat !== host.activeId()) return;
    if (!host.run.keepsRun(eventRun)) return;
    host.activity.notePlan(eventRun, entries);
    return;
  }
  // A Board's Messages and Files are read by the Board's own Thread and
  // Library, never by a private Chat projection. One Board event re-reads
  // the lists, the open Board, and the Thread it shows.
  if (
    (event.kind === "neha.message.added" ||
      event.kind === "neha.file.added" ||
      event.kind === "neha.file.deleted") &&
    chat !== null &&
    host.isBoardConversation(chat)
  ) {
    // The Board's own surfaces re-read what the Message or File changed; the
    // Board lists themselves did not change. Bot Library also lists Board
    // Files authored by a Bot, so bump `fileEvents` on File changes too.
    host.setBoardContentEvents((count) => count + 1);
    if (event.kind === "neha.file.added" || event.kind === "neha.file.deleted") {
      host.setFileEvents((count) => count + 1);
    } else if (event.kind === "neha.message.added") {
      foldBoardMessageUnread(host, event, chat);
      const data = event.data as Record<string, unknown>;
      const run = typeof data.run === "string" ? data.run : null;
      if (!(data.quiet === true || (run !== null && host.run.isQuiet(run)))) {
        const live = liveMessageOfEvent(host, event, chat);
        if (live) {
          const thread = eventThreadId(host, event) ?? live.id;
          host.threadCache?.appendLiveMessage(chat, thread, live);
        }
      }
    }
    return;
  }
  if (applyGroupBoardEvent(host.groupEvents, event)) {
    if (groupId !== null) {
      const active = groupId === (host.activeId?.() ?? null);
      const principal =
        event.kind === "neha.group.grant_revoked" && "principal" in event.data
          ? event.data.principal
          : null;
      const everyone =
        typeof principal === "object" &&
        principal !== null &&
        (principal as { kind?: unknown }).kind === "everyone";
      const grantRevokedSelf =
        event.kind === "neha.group.grant_revoked" &&
        (selfMember(host, principal) ||
          (everyone && !staysReadableAfterEveryoneRevoked(host, groupId)));
      if (
        event.kind === "neha.group.deleted" ||
        grantRevokedSelf ||
        (event.kind === "neha.group.member_removed" && selfMember(host, event.data.member))
      ) {
        host.cache?.evict(groupId);
        host.threadCache?.evictGroup(groupId);
        host.threadCache?.evictThreadsByConversation(groupId);
      } else if (
        !active &&
        (event.kind === "neha.group.grant_revoked" ||
          event.kind === "neha.group.archived" ||
          event.kind === "neha.group.member_added" ||
          event.kind === "neha.group.member_removed" ||
          event.kind === "neha.group.grant_set" ||
          event.kind === "neha.group.updated" ||
          event.kind === "neha.group.bot_subscription_set" ||
          event.kind === "neha.group.canvas_saved")
      ) {
        host.cache?.markDirty(groupId);
        host.threadCache?.markGroupDirty(groupId);
      }
    }
    if (event.kind === "neha.board.deleted" || event.kind === "neha.board.grant_revoked") {
      const revokedBoardId = revokedBoardIdForViewer(event, host.accountId?.());
      if (revokedBoardId !== null) {
        host.threadCache?.evictThreadsByConversation(revokedBoardId);
      }
    }
    if (event.kind === "neha.thread.archived") {
      const thread = typeof event.data.thread === "string" ? event.data.thread : null;
      if (event.data.archived === true && chat !== null && thread !== null) {
        applyLocalThreadRead(host.setChatState, chat, thread, event.seq);
      }
      if (chat !== null && chat !== (host.activeId?.() ?? null)) {
        host.threadCache?.markGroupDirty(chat);
        if (!host.isBoardConversation(chat)) host.cache?.markDirty(chat);
      }
    }
    if (
      event.kind === "neha.task.created" &&
      event.data.owner === host.accountId() &&
      typeof event.data.group === "string" &&
      typeof event.data.root_message === "string"
    ) {
      host.noteParticipatedThread?.(event.data.group, event.data.root_message);
    }
    // A membership or grant change can take away (or grant) the right to
    // answer what the Group holds: one debounced read of the authoritative
    // list reconciles every attention projection.
    if (
      event.kind === "neha.group.grant_set" ||
      event.kind === "neha.group.grant_revoked" ||
      event.kind === "neha.group.member_added" ||
      event.kind === "neha.group.member_removed" ||
      event.kind === "neha.group.archived" ||
      event.kind === "neha.group.deleted" ||
      event.kind === "neha.board.grant_set" ||
      event.kind === "neha.board.grant_revoked" ||
      event.kind === "neha.board.archived" ||
      event.kind === "neha.board.deleted" ||
      // A Board Task that reached a terminal state may enter the digest's
      // recent outcomes; one authoritative read brings its title and links.
      event.kind === "neha.task.state_changed" ||
      // Archiving a Thread moves it out of the active stream and clears its
      // unread/attention projections.
      event.kind === "neha.thread.archived"
    ) {
      host.scheduler.queueAttentionRefresh();
    }
    return;
  }
  if (event.kind === "neha.group.state_changed") {
    if (groupId !== null) {
      if (groupId !== (host.activeId?.() ?? null)) {
        host.cache?.markDirty(groupId);
        host.threadCache?.markGroupDirty(groupId);
      } else {
        host.setChatState?.((draft) => {
          draft.groupStateVersion += 1;
        });
      }
      void host.groups.refreshGroups({ coalesce: true });
      void host.groups.refreshGroupApprovals(groupId);
      void host.groups.refreshGroupQuestions(groupId);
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
    const owner = chat ?? (run ? host.registry.chatOf(run) : null);
    const quietRun =
      ("quiet" in event.data && event.data.quiet === true) ||
      (run !== null && host.run.isQuiet(run));
    // An end names no Subagent, and the caller is about to take its background
    // line away: a Run the page knows only from that line is recognized here,
    // before the line goes, so its end cannot settle the Chat's own state.
    if (event.kind === "neha.run.finished" && run && host.background.isBackgroundRun(run)) {
      host.registry.markSubagent(run);
    }
    host.background.applyBackground(event, event.data, owner ?? null, run);
    if (owner && host.isGroupConversation(owner)) {
      void host.groups.refreshGroups({ coalesce: true });
    }
    if (owner && !quietRun && host.isBoardConversation?.(owner)) {
      host.setBoardContentEvents((count) => count + 1);
    }
  }
  if (
    event.kind === "neha.bot.created" ||
    event.kind === "neha.chat.created" ||
    event.kind === "neha.computer.created" ||
    event.kind === "neha.provider.added" ||
    event.kind === "neha.provider.removed"
  ) {
    // The first Bot arrives with the workspace or after a Provider connects.
    // A wide window opens the default Chat once that event brings the first
    // conversation; a phone keeps its roster until the User chooses one. A
    // burst starts one read and queues one reread, so the last event still
    // asks for the open.
    const firstOpen =
      !host.isMobile() && host.chat.chats.length === 0 && host.chat.groups.length === 0;
    void host.record().loadWorkspace(firstOpen);
    // A Computer another client paired or created is one the Settings
    // surface lists.
    if (event.kind === "neha.computer.created") {
      host.setComputerEvents((count) => count + 1);
      void host.computers.refreshComputers({ coalesce: true });
    }
    return;
  }
  if (event.kind === "neha.user.primary_bot_set") {
    if (event.data.user !== host.accountId()) return;
    void host.bots.refreshBots({ coalesce: true });
    const opened = host.pageBotId();
    if (opened) void host.botPage.reloadPageBot(opened);
    return;
  }
  // A User joined, a role moved, or an Admin changed the Space's settings,
  // Desktop quotas, or concurrency limits: the People section reads the Users
  // and the First Bot setting again, the Computers section reads the quotas,
  // Settings reads the limits, and the signed-in account takes its own role
  // from the same answer.
  if (
    event.kind === "neha.user.joined" ||
    event.kind === "neha.user.removed" ||
    event.kind === "neha.user.updated" ||
    event.kind === "neha.user.transferred" ||
    event.kind === "neha.space.updated" ||
    event.kind === "neha.space.quotas_updated" ||
    event.kind === "neha.space.limits_updated"
  ) {
    if (event.kind === "neha.space.updated") {
      const allow = event.data.allow_personal_providers;
      const paused = event.data.automations_paused;
      const policy: Partial<SpacePolicyState> = {};
      if (typeof allow === "boolean") policy.allowPersonalProviders = allow;
      if (typeof paused === "boolean") policy.automationsPaused = paused;
      if (Object.keys(policy).length > 0) host.updateSpacePolicy(policy);
      if (typeof paused === "boolean") host.automation.applySpacePaused(paused);
      host.updateSettings({
        ...(typeof allow === "boolean" ? { allowPersonalProviders: allow } : {}),
        ...(typeof paused === "boolean" ? { automationsPaused: paused } : {}),
      });
    }
    if (event.kind === "neha.user.updated" || event.kind === "neha.user.transferred") {
      host.refreshFeatureFlags();
    }
    host.setPeopleEvents((count) => count + 1);
    if (event.kind === "neha.user.removed") {
      host.scheduler.queueAttentionRefresh();
      // A departed User can still be named by a Bot until the Space's cleanup
      // reaches it. The roster and an open Bot page both read the authoritative
      // access and Users again; the page read also replaces `pageUsers`, which
      // is what the sharing editor uses to prune a departed pick.
      void host.bots.refreshBots({ coalesce: true }).then((ok) => {
        // A cancelled or disposed roster read resolves false; it must not
        // reload the page it never answered.
        if (!ok) return;
        const opened = host.pageBotId();
        if (opened) void host.botPage.reloadPageBot(opened);
      });
    }
    return;
  }
  // Another Admin created or revoked a pending invitation: the People section
  // reads the list again, so a used or revoked link leaves the screen.
  if (event.kind === "neha.invitation.changed") {
    host.setPeopleEvents((count) => count + 1);
    return;
  }
  // Another client changed a Local Computer's execution or app policy: the
  // Settings pane shows it, and it governs every Bot of that owner there.
  if (
    event.kind === "neha.computer.execution_policy" ||
    event.kind === "neha.computer.app_grant_set" ||
    event.kind === "neha.computer.app_grant_revoked" ||
    event.kind === "neha.computer.foreground_policy_set"
  ) {
    host.setComputerEvents((count) => count + 1);
    void host.computers.refreshComputers({ coalesce: true });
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
    host.setComputerEvents((count) => count + 1);
    void host.computers.refreshComputers({ coalesce: true });
    // A Grant also changes the Bot's own view, and the Chat's selector reads
    // it from there.
    void host.bots.refreshBots({ coalesce: true });
    const opened = host.pageBotId();
    if (opened) void host.botPage.reloadPageBot(opened);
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
    if (event.kind === "neha.bot.moved") {
      void host.computers.refreshComputers({ coalesce: true });
    }
    void host.bots.refreshBots({ coalesce: true }).then((ok) => {
      // A cancelled or disposed roster read resolves false; it must not reload
      // the page it never answered.
      if (!ok) return;
      const opened = host.pageBotId();
      if (opened) void host.botPage.reloadPageBot(opened);
    });
    // A rename renames the Chat on screen too: its header names the Bot, so
    // it shows the new name without waiting for a read. A picture or a
    // description updates the header, empty state, open details, and roster
    // the same way.
    // A Bot's sharing change can take away (or grant) the right to answer
    // what waits for it, even while a Run keeps working.
    if (event.kind === "neha.bot.access.changed") host.scheduler.queueAttentionRefresh();
    const name = retiredField("name", isString);
    const bot = retiredField("bot", isString);
    if (bot !== null) {
      const chatIds = chatIdsOfBot(host, bot);
      if (
        event.kind === "neha.bot.access.changed" &&
        !botReadableBy(host, bot, event.data.access)
      ) {
        host.cache?.evictByBot(bot, chatIds);
        for (const chatId of chatIds) host.threadCache?.evictThreadsByConversation(chatId);
      } else {
        host.cache?.markDirtyByBot(bot, { clearComputer: event.kind === "neha.bot.moved" });
      }
    }
    const patch: Partial<Bot> = {};
    if (name !== null) patch.name = name;
    if (event.kind === "neha.bot.updated") {
      if (event.data.picture !== undefined) patch.picture = event.data.picture;
      if (event.data.clear_description === true) {
        patch.description = undefined;
      } else if (event.data.description !== undefined) {
        patch.description = event.data.description;
      }
    }
    if (bot !== null && Object.keys(patch).length > 0) {
      host.updateChat({
        bots: host.chat.bots.map((known) => (known.id === bot ? { ...known, ...patch } : known)),
        ...(host.chat.activeBot?.id === bot
          ? { activeBot: { ...host.chat.activeBot, ...patch } }
          : {}),
        ...(host.chat.pageBot?.id === bot ? { pageBot: { ...host.chat.pageBot, ...patch } } : {}),
      });
    }
    return;
  }
  if (event.kind === "neha.bot.deleted") {
    // A deleted Bot takes every wait it asked for with it; the authoritative
    // list retires what the page still derives.
    host.scheduler.queueAttentionRefresh();
    const bot = typeof event.data.bot === "string" ? event.data.bot : null;
    if (bot) {
      const chatIds = chatIdsOfBot(host, bot);
      host.cache?.evictByBot(bot, chatIds);
      for (const chatId of chatIds) host.threadCache?.evictThreadsByConversation(chatId);
      const groups = Array.isArray(event.data.groups)
        ? event.data.groups.filter((value): value is string => typeof value === "string")
        : [];
      for (const groupId of groups) {
        host.threadCache?.evictGroup(groupId);
        host.threadCache?.evictThreadsByConversation(groupId);
      }
      void host.bots.applyBotDeleted(bot);
    }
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
    host.setLibraryEvents((count) => count + 1);
    void host.bots.refreshBots({ coalesce: true });
    const opened = host.pageBotId();
    if (opened) void host.botPage.reloadPageBot(opened);
    return;
  }
  if (event.kind === "neha.rule.added" || event.kind === "neha.rule.removed") {
    // The open Bot page reads its own rules, and the Settings dialog's
    // Approvals section reads the User's saved rules.
    host.setRuleEvents((count) => count + 1);
    void host.botPage.refreshRules();
    return;
  }
  if (
    event.kind === "neha.approval_exception.added" ||
    event.kind === "neha.approval_exception.removed" ||
    event.kind === "neha.approval_exception.toggled"
  ) {
    // The User's own plain-language exceptions changed: an open Settings
    // Approvals or Preferences pane reads the preference pair again through
    // the same counter that announces rule changes.
    const user = typeof event.data.user === "string" ? event.data.user : null;
    if (user === null || user === host.accountId()) {
      host.setRuleEvents((count) => count + 1);
    }
    return;
  }
  if (event.kind === "neha.memory.added" || event.kind === "neha.memory.removed") {
    // A memory event names its Bot only when it adds an entry; a removal
    // belongs to the Bot whose page is open, so any open page reads again. A
    // page that is still opening reads once more after its first answer,
    // because that answer may predate the event.
    const changed = retiredField("bot", isString);
    host.botPage.memoryChanged(changed);
    return;
  }
  if (host.automation.applyEvent(event)) return;
  if (event.kind === "neha.provider.models_updated" || event.kind === "neha.provider.updated") {
    host.setProviderEvents((count) => count + 1);
    return;
  }
  // A Page change: every Page Card, and the viewer when one is open, reads
  // its Page again. The Card and the viewer keep a generation guard, so an
  // answer about an older Page never overwrites a newer one, and a Page the
  // reader may no longer read closes instead of showing the last answer.
  if (isPageEvent(event.kind)) {
    host.setPageEvents((count) => count + 1);
    return;
  }
  if (event.kind.startsWith("neha.vault.")) host.setVaultEvents((count) => count + 1);
  // A File changed. The event still refreshes the open Chat below; the count
  // is what tells a Bot's Library that its Files changed.
  if (event.kind === "neha.file.added" || event.kind === "neha.file.deleted") {
    host.setFileEvents((count) => count + 1);
    if (chat !== null && chat !== host.activeId()) {
      host.cache?.markDirty(chat);
      if (event.kind === "neha.file.deleted") {
        const fileId = typeof event.data.file === "string" ? event.data.file : null;
        if (fileId) host.cache?.deleteFile(chat, fileId);
      }
    }
  }
  // An event that changed what a library holds or who may use it: the views
  // read the lists it touched again. Every other event leaves them alone.
  if (isLibraryEvent(event.kind)) host.setLibraryEvents((count) => count + 1);
  const run = retiredField("run", isString);
  if (event.kind === "neha.message.added" && chat) {
    if (retiredField("quiet", isBoolean) === true || (run !== null && host.run.isQuiet(run)))
      return;
    const text = typeof event.data.text === "string" ? event.data.text : "";
    const carried = typeof event.data.file === "string" ? event.data.file : null;
    const listedFiles = Array.isArray(event.data.files)
      ? event.data.files.filter((value): value is string => typeof value === "string")
      : [];
    // The legacy `file` is canonical even when an older event's `files`
    // projection omitted it or put it later. Files-only events are Messages
    // too: they must reach the live retention and the preview below.
    const carriedFiles =
      carried === null ? listedFiles : [carried, ...listedFiles.filter((file) => file !== carried)];
    // A tool's Card arrives with the Message that carries it; keep it for the
    // read that follows, which may answer with the record as it was before.
    const card = readCard(event.data.card);
    // A silent RunFinished has no Message. If an older record still names an
    // empty reply, it must not create an empty row or an unread mark.
    if (text === "" && carriedFiles.length === 0 && card === null) return;
    const id = typeof event.data.message === "string" ? event.data.message : null;
    if (card?.kind === "question" && card.question && id && event.author.kind === "bot" && run) {
      const input = readQuestionInput(card.input);
      if (input !== null) {
        showQuestion(host.setChatState, {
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
          input,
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
    const shown = chat === host.activeId();
    const known = shown ? host.chat.messages.find((message) => message.id === id) : undefined;
    const handoff = readHandoff(event.data.handoff);
    const automation = readAutomation(event.data.automation);
    const replyTo = typeof event.data.reply_to === "string" ? event.data.reply_to : null;
    const sourceChannel =
      event.data.source_channel === "weixin" || event.data.source_channel === "telegram"
        ? event.data.source_channel
        : undefined;
    const replied = replyTo ? host.chat.messages.find((message) => message.id === replyTo) : null;
    const replyThread = replyTo
      ? (replied?.thread_id ?? replied?.id ?? host.registry.threadOfMessage?.(replyTo))
      : undefined;
    const runMessage = run
      ? host.chat.messages.find(
          (message) => message.run === run || (message.runs ?? []).includes(run),
        )
      : undefined;
    const activeRunThread = run
      ? (host.chat.activeGroup?.id === chat
          ? host.chat.activeGroup
          : host.chat.groups.find((g) => g.id === chat)
        )?.active_runs.find((entry) => entry.run === run)?.thread_id
      : undefined;
    const runThread = run
      ? (host.registry.threadOf(run) ?? activeRunThread ?? runMessage?.thread_id ?? runMessage?.id)
      : undefined;
    const threadId =
      retiredField("thread_id", isString) ??
      retiredField("thread", isString) ??
      replyThread ??
      runThread;
    if (shown) {
      host.setChatState((draft) => {
        draft.groupMessageVersion += 1;
      });
    }
    const isActiveGroup = host.chat.activeGroup?.id === chat;
    const isGroup = isActiveGroup || host.isGroupConversation?.(chat) === true;
    const isThreadReply = Boolean((threadId && threadId !== id) || replyTo !== null);
    const isGroupThreadReply = isActiveGroup && isThreadReply;
    // Against an older Space that does not yet project `thread_id` onto live
    // `MessageAdded` events, a Run-scoped Bot Message whose Run is not mapped
    // to a root is almost always a Thread reply (e.g. ProcessEvent wake or
    // SubagentDelivery). Do not splice it into the `roots_only` stream;
    // `queueRefresh()` below brings any genuine Bot root authoritatively.
    const unattributedGroupBotMessage =
      isGroup && event.author.kind === "bot" && run !== null && !threadId && !automation;
    if (isGroup) {
      if (id && isThreadReply) {
        const resolvedThread = threadId ?? replyTo ?? undefined;
        if (resolvedThread) {
          host.registry.noteMessageThread?.(id, resolvedThread, chat);
          for (const targetRun of [run, ...runs]) {
            if (targetRun) host.registry.setThread?.(targetRun, resolvedThread, chat);
          }
        }
      } else if (id && !unattributedGroupBotMessage) {
        host.registry.noteMessageThread?.(id, id, chat);
        for (const targetRun of [run, ...runs]) {
          if (targetRun) {
            host.registry.setThread?.(targetRun, id, chat);
            host.registry.noteRootRun?.(targetRun);
          }
        }
      } else if (threadId) {
        for (const targetRun of [run, ...runs]) {
          if (targetRun) host.registry.setThread?.(targetRun, threadId, chat);
        }
      }
    }
    const liveMessage: Message | null = id
      ? {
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
          ...(isGroup && threadId ? { thread_id: threadId } : {}),
          ...(handoff ? { handoff } : {}),
          ...(automation ? { automation } : {}),
          ...(sourceChannel ? { source_channel: sourceChannel } : {}),
          file: carried,
          ...(carriedFiles.length > 0 ? { files: carriedFiles } : {}),
          ...(card ? { card } : {}),
        }
      : null;
    if (shown && card && id && !known?.card) host.retention.keepCard(id, chat, card);
    // The read that follows may predate the record's write of this Message,
    // so the live event keeps the whole Message, not only its Card. Non-root
    // Group Thread replies are excluded so `roots_only` Group reads do not
    // leave them unretired in the root stream; `groupMessageVersion` triggers
    // open ThreadView reloads directly.
    if (shown && liveMessage && !known && !isGroupThreadReply && !unattributedGroupBotMessage) {
      host.retention.keepMessage(liveMessage);
    }
    // An inactive Conversation's snapshot takes the same live Message so
    // switching to it shows the Message the roster already previewed. A gap
    // stops the append until a full read replaces the snapshot.
    if (chat !== host.activeId() && liveMessage) {
      host.cache?.markDirty(chat);
      const mainStreamAllowed = !isGroup || (!isThreadReply && !unattributedGroupBotMessage);
      if (mainStreamAllowed) host.cache?.appendLiveMessage(chat, liveMessage);
    }
    if (isGroup && liveMessage) {
      const thread =
        isThreadReply && (threadId ?? replyTo ?? id) !== null ? (threadId ?? replyTo ?? id) : id;
      if (thread) host.threadCache?.appendLiveMessage(chat, thread, liveMessage);
    }
    // A `skill_save` Card records a Skill's save state, so the record never
    // names it in a Chat's preview; the live stream leaves the existing
    // preview alone for the same reason. Every other Card-only Message has no
    // prose text: a view Card supplies its title, while other Cards name the
    // app instead. The event's own time keeps the row's clock current without
    // a read.
    if (previewableCard(card)) {
      setPreview(host.setChatState, chat, {
        text: text.trim() === "" ? cardSummary(card) : text,
        file: carriedFiles.length > 0,
        card: card !== null,
        at: event.at,
      });
    }
    // A Bot reply names its Run, which is how the page learns which Chat a
    // Run belongs to: the events that end a Run name no Chat.
    if (run) {
      host.registry.noteRun(run, chat, event.author.kind === "bot" ? event.author.id : null);
    }
    // A reply that carries a File names the Run that made it, so the File
    // belongs to that Run's work: only a Bot reply does. A File the User
    // uploaded is theirs, and a File another Run of the same Bot made is
    // that Run's.
    if (
      event.author.kind === "bot" &&
      carried &&
      run &&
      host.readsConversation(chat) &&
      host.run.keepsRun(run)
    ) {
      host.activity.noteFile(run, carried);
    }
    const knownGroupObj = host.chat.groups.find((group) => group.id === chat);
    const knownGroup = knownGroupObj !== undefined;
    const knownChat = host.chat.chats.some((known) => known.id === chat);
    if (event.seq && event.seq !== "optimistic") {
      host.setChatState((draft) => {
        draft.latestSeqs[chat] = maxSeq(draft.latestSeqs[chat], event.seq);
        if (knownChat || (knownGroup && !isThreadReply && !unattributedGroupBotMessage)) {
          draft.latestMainSeqs[chat] = maxSeq(draft.latestMainSeqs[chat], event.seq);
        }
      });
    }
    const ownMessage = event.author.kind === "user" && event.author.id === host.accountId();
    if (ownMessage && knownGroup) {
      const ownThreadId = isThreadReply ? (threadId ?? replyTo ?? undefined) : (id ?? undefined);
      if (ownThreadId) host.noteParticipatedThread?.(chat, ownThreadId);
    }
    const visibleForUnread =
      text.trim() !== "" || carriedFiles.length > 0 || (card !== null && previewableCard(card));
    const mentions = Array.isArray(event.data.mentions)
      ? event.data.mentions.filter((value): value is string => typeof value === "string")
      : [];
    const accountId = host.accountId();
    const mentionedSelf = accountId !== null && mentions.includes(accountId);
    const actingSelf = accountId !== null && event.acting === accountId;
    const tabVisible = isTabVisible();
    if (!ownMessage && visibleForUnread) {
      if (knownGroup) {
        const resolvedThreadId = isThreadReply ? (threadId ?? replyTo ?? undefined) : undefined;
        const rootMsg = resolvedThreadId
          ? host.chat.messages.find((message) => message.id === resolvedThreadId)
          : undefined;
        const participatesInThread =
          accountId !== null &&
          resolvedThreadId !== undefined &&
          ((rootMsg?.author.kind === "user" && rootMsg.author.id === accountId) ||
            host.participatesInThread?.(chat, resolvedThreadId) === true ||
            host.chat.unreadThreads[chat]?.[resolvedThreadId] !== undefined);
        const soloOwner = isSoloOwnerGroup(knownGroupObj, accountId);
        const streamVisible = host.isGroupStreamVisible?.() ?? true;
        const viewingMain = tabVisible && host.readsConversation(chat) && streamVisible;
        const viewingThread =
          tabVisible &&
          host.readsConversation(chat) &&
          resolvedThreadId !== undefined &&
          host.activeThreadId?.() === resolvedThreadId;
        if (!isThreadReply && viewingMain && event.seq && event.seq !== "optimistic") {
          host.onLiveMessageRead?.(chat, event.seq);
        }
        applyLiveMessageUnread(host.setChatState, {
          conversation: chat,
          isGroup: true,
          soloOwnerGroup: soloOwner,
          isThreadReply,
          threadId: resolvedThreadId,
          rootPreview: rootMsg?.text ?? "",
          participatesInThread,
          mentionedSelf,
          actingSelf,
          author: event.author,
          text: text.trim() === "" ? cardSummary(card) : text,
          file: carriedFiles.length > 0,
          card: card !== null,
          at: event.at,
          seq: event.seq,
          viewingMain,
          viewingThread,
        });
        if (
          isThreadReply &&
          !viewingThread &&
          !soloOwner &&
          !participatesInThread &&
          !mentionedSelf &&
          !actingSelf &&
          !host.hasCompleteParticipatedThreads?.()
        ) {
          // Participation list was truncated or not yet loaded; refresh
          // authoritative read state.
          host.scheduleReadStateRefresh?.();
        }
      } else if (knownChat) {
        const viewingChat = tabVisible && host.readsConversation(chat);
        if (viewingChat && event.seq && event.seq !== "optimistic") {
          host.onLiveMessageRead?.(chat, event.seq);
        } else if (event.author.kind === "bot" && !viewingChat) {
          applyLiveMessageUnread(host.setChatState, {
            conversation: chat,
            isGroup: false,
            soloOwnerGroup: false,
            isThreadReply: false,
            participatesInThread: true,
            mentionedSelf: false,
            actingSelf,
            author: event.author,
            text: text.trim() === "" ? cardSummary(card) : text,
            file: carriedFiles.length > 0,
            card: card !== null,
            at: event.at,
            seq: event.seq,
            viewingMain: false,
            viewingThread: false,
          });
        }
      } else if (!tabVisible || !host.readsConversation(chat)) {
        if (event.author.kind === "bot") markUnread(host.setChatState, chat);
        else host.rememberPendingUnknownUnread(chat);
      }
    }
    // A Group Thread reply reaches its view through `groupMessageVersion`;
    // the root stream did not change. Files belong to the whole Conversation.
    if (chat === host.activeId()) {
      if (isGroup && isThreadReply) {
        if (carriedFiles.length > 0) host.scheduler.queueRefresh({ files: true });
      } else {
        host.scheduler.queueRefresh(
          carriedFiles.length ? { messages: true, files: true } : { messages: true },
        );
      }
    }
    return;
  }
  if (event.kind === "neha.chat.compacted") {
    // A compaction moves the boundary Message the Chat marks, and only a read
    // of the record answers with the new mark; the summary the event carries
    // is the Model's, never the stream's. The open Chat reads its record
    // again, and a read that lands after the reader moved on is dropped.
    if (chat && host.chat.activeChat?.id === chat) host.scheduler.queueRefresh();
    else patchInactiveCache(host, chat);
    return;
  }
  if (event.kind === "neha.run.queued") {
    if (run) {
      // Historical records and test fixtures may omit `origin`; the record's
      // default is a User Run. A `subagent` without an origin names a Subagent.
      const origin =
        typeof event.data.origin === "string"
          ? event.data.origin
          : typeof event.data.subagent === "string"
            ? "subagent"
            : "user";
      host.registry.noteRunContext?.(run, origin, event.data.external_taint);
    }
    if (event.data.quiet === true) {
      if (run) host.run.noteQuiet(run);
      return;
    }
    if (run && chat) {
      const bot = typeof event.data.bot === "string" ? event.data.bot : null;
      const subagentTitle =
        typeof event.data.subagent_title === "string" ? event.data.subagent_title : "";
      const subagent = typeof event.data.subagent === "string" || event.data.origin === "subagent";
      const taskBound =
        event.data.origin === "board_task" ||
        ((event.data.origin === "subagent_delivery" || event.data.origin === "process_event") &&
          typeof event.data.subagent_parent === "string" &&
          event.data.subagent_parent !== "");
      host.registry.noteRun(run, chat, bot, event.data.subagent_title);
      if (taskBound) host.registry.noteTaskBoundRun?.(run);
      const isGroupChat =
        host.chat.activeGroup?.id === chat || host.isGroupConversation?.(chat) === true;
      const isBoardChat = !isGroupChat && host.isBoardConversation?.(chat) === true;
      if (isGroupChat || isBoardChat) {
        const queuedThread = resolveContainerRunThread(host, chat, run, event.data, isBoardChat);
        if (queuedThread) {
          host.registry.setThread?.(run, queuedThread, chat);
          if (isGroupChat && isRootTriggeredRun(event.data, queuedThread)) {
            host.registry.noteRootRun?.(run);
          }
        }
      }
      // A Subagent's turn is its parent's work in the background: it is
      // recorded here so every later event about the Run is recognized, but
      // it holds no place in the Chat's own projection.
      if (subagent) {
        host.registry.noteSubagent(run, chat, event.data.subagent_title, bot);
        const parent =
          typeof event.data.subagent_parent === "string" && event.data.subagent_parent !== ""
            ? event.data.subagent_parent
            : null;
        // The parent Run's inline stream keeps a key node for this child.
        if (parent && parent !== run) {
          host.activity.registerSubagent(parent, {
            run,
            title: subagentTitle,
            status: "running",
            ...(event.at ? { at: event.at } : {}),
            ...(bot ? { bot } : {}),
          });
        }
      }
      host.activity.noteStartedAt(run, event.at);
      host.background.holdChatRun(chat, run, "queued");
      // The command result may hold an older place than the record does.
      if (host.activeId() === chat && host.run.isFollowing(run)) void host.run.refreshRunPlace(run);
    }
    return;
  }
  if (event.kind === "neha.run.started") {
    if (retiredField("quiet", isBoolean) === true || (run !== null && host.run.isQuiet(run)))
      return;
    if (!run || !chat) return;
    const bot = typeof event.data.bot === "string" ? event.data.bot : null;
    const subagentTitle = retiredField("subagent_title", isString);
    host.registry.noteRun(run, chat, bot, subagentTitle);
    const isGroupChat =
      host.chat.activeGroup?.id === chat || host.isGroupConversation?.(chat) === true;
    const isBoardChat = !isGroupChat && host.isBoardConversation?.(chat) === true;
    if (isGroupChat || isBoardChat) {
      const startedThread = resolveContainerRunThread(host, chat, run, event.data, isBoardChat);
      if (startedThread) {
        host.registry.setThread?.(run, startedThread, chat);
        if (isGroupChat && isRootTriggeredRun(event.data, startedThread)) {
          host.registry.noteRootRun?.(run);
        }
      }
    }
    if (typeof event.data.subagent === "string")
      host.registry.noteSubagent(run, chat, subagentTitle, bot);
    // A started Subagent Run updates its background line (the caller already
    // did) and nothing else: no wait, no Activity card, no follow.
    if (host.registry.isSubagent(run)) {
      host.activity.noteSubagentStatus(run, "running");
      return;
    }
    host.activity.noteStartedAt(run, event.at);
    setWait(host.setChatState, run, null);
    host.background.holdChatRun(chat, run, "running");
    if (host.activeId() !== chat) return;
    // A Run of the Chat on screen keeps a card from the moment it starts: the
    // page may follow a newer queued Run, and the Run that works ahead of it
    // is the work the stream shows.
    if (!host.chat.activeGroup) {
      host.background.updateGroupActivity(
        run,
        (current) => current ?? host.run.initialActivity(run, event.at),
      );
    }
    if (host.run.isFollowing(run)) {
      host.run.advanceRun(run, "running", undefined, event.at);
    } else if (host.run.followed()) {
      // Another Run of this Bot left the queue; read the place we hold now.
      const followed = host.run.followed();
      if (followed?.step === "queued") void host.run.refreshRunPlace(followed.run);
    } else {
      // Another client started this Run; follow it from the record.
      host.run.followRun(run, "running", undefined, event.at);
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
    host.run.settleRacedWait(run);
  }
  if (event.kind === "neha.run.step" && run && host.run.keepsRun(run)) {
    host.activity.noteStep(run, stepOf(event.data));
    const activities = webActivitiesOf(event.data.web_activities);
    if (activities.length > 0) {
      host.activity.noteWebActivities(run, stepOf(event.data), activities);
    }
    if (event.data.usage != null) host.runUsage.queueRunUsage(run);
  }
  if (event.kind === "neha.run.reply" && run && host.run.keepsRun(run)) {
    const activities = webActivitiesOf(event.data.web_activities);
    if (activities.length > 0) {
      host.activity.noteWebActivities(run, stepOf(event.data), activities);
    }
    if (event.data.usage != null) host.runUsage.queueRunUsage(run);
  }
  if (event.kind === "neha.run.planned") {
    // The event names no Chat: the page keys the plan by Run, and a Chat's row
    // reads it from the Run that Chat works on.
    if (!run) return;
    if (host.registry.isSubagent(run)) return;
    if (host.run.isQuiet(run)) return;
    const entries = planEntriesOf(event.data);
    if (!entries) return;
    host.activity.notePlan(run, entries);
    return;
  }
  if (event.kind === "neha.action.started" && run) {
    const tool = toolOf(event.data);
    const server = serverOf(event.data);
    const action = actionOf(event.data);
    const target = typeof event.data.computer === "string" ? event.data.computer : null;
    const intent = screenIntentOf(tool, server, event.data.arguments);
    const summary = liveActionSummary(
      tool,
      server,
      event.data.arguments,
      host.activity.processLabelsOf?.(run),
    );
    // Remember pending `process_start` labels before the keepsRun gate so a
    // replayed start still maps its session when `neha.action.finished` lands.
    if (server === null && tool === "process_start") {
      host.activity.rememberProcessStart?.(run, action, summary);
    }
    // Match `neha_record::state::taint::reads_library_page`: `space_read_context`
    // with a non-empty `page` argument taints the Run externally if it succeeds.
    if (
      server === null &&
      tool === "space_read_context" &&
      event.data.arguments != null &&
      typeof event.data.arguments === "object" &&
      typeof (event.data.arguments as Record<string, unknown>).page === "string" &&
      (event.data.arguments as Record<string, unknown>).page !== ""
    ) {
      host.registry?.noteExternalPageRead?.(run, action);
    }
    // A reopened Chat can replay this start before its Run is followed, so
    // remember the safe intent before the keepsRun gate. A later ActionFinished
    // or RunFinished forgets it; an Unknown action with this evidence is the
    // only restored action we may treat as still running.
    if (intent) host.activity.rememberActionIntent(run, action, intent);
    if (host.run.keepsRun(run)) {
      host.activity.startAction(
        run,
        stepOf(event.data),
        action,
        tool,
        server,
        target,
        intent ?? host.activity.cachedActionIntent(run, action),
        summary,
        event.at,
      );
      // Remember which actions ran on an SSH Computer: a granted one may be
      // shown while the Chat's Home is Local or Hosted.
      const mine = host.chat.computers.find((known) => known.id === target);
      if (mine?.kind === "ssh") host.computers.noteSshAction(action);
    }
  }
  if (event.kind === "neha.action.finished" && run) {
    const refusal = event.data as { refused_reason?: unknown; refused_computer?: unknown };
    if (
      refusal.refused_reason === "desktop_locked" &&
      typeof refusal.refused_computer === "string"
    ) {
      host.noteDesktopRefusal?.(run, refusal.refused_computer);
    }
    const action = actionOf(event.data);
    host.activity.forgetActionIntent(run, action);
    const tool = toolOf(event.data);
    const server = serverOf(event.data);
    const finishedLibraryPageRead = host.registry?.takeExternalPageRead?.(run, action) === true;
    if (
      server !== null ||
      tool === "web_search" ||
      tool === "web_fetch" ||
      (finishedLibraryPageRead && event.data.status === "succeeded")
    ) {
      host.registry?.markExternalTaint?.(run);
    }
    const output = typeof event.data.output === "string" ? event.data.output : null;
    const error = typeof event.data.error === "string" ? event.data.error : null;
    const image = typeof event.data.image === "string" ? event.data.image : null;
    const status = actionStatusOf(event.data.status);
    const truncated = event.data.truncated === true;
    const omittedBytes =
      typeof event.data.omitted_bytes === "number" ? event.data.omitted_bytes : null;
    if (server === null && tool === "process_start") {
      const startLabel = host.activity.takeProcessStart?.(run, action);
      if (
        startLabel !== undefined &&
        event.data.status === "succeeded" &&
        !truncated &&
        (omittedBytes ?? 0) === 0
      ) {
        const session = processSessionFromOutput(output);
        if (session !== null) host.activity.recordProcessLabel?.(run, session, startLabel);
      }
    }
    const shell = event.data.shell;
    const resultHint = liveActionResultHint({
      tool,
      server,
      status: typeof event.data.status === "string" ? event.data.status : null,
      output,
      truncated,
      omittedBytes,
      exitCode: shell?.exit_code ?? null,
    });
    // A finished web tool's sources are the links the row shows: a search's
    // results or the page a fetch read. Only the built-in tools carry them;
    // the JSON parse keeps http(s) sources and drops everything else. Every
    // other action keeps the runtime's shorter call shape.
    const sources = server === null ? webActionSources(tool, null, output) : [];
    // A Run a stop settled is no longer active, so its interrupted action's
    // end belongs to the stopped row that already holds the tool.
    if (host.run.keepsRun(run)) {
      host.activity.finishAction(
        run,
        stepOf(event.data),
        action,
        status,
        error,
        image,
        resultHint,
        ...(sources.length > 0 ? [sources] : []),
      );
    } else {
      host.activity.finishStoppedAction(
        run,
        stepOf(event.data),
        action,
        status,
        error,
        image,
        resultHint,
        ...(sources.length > 0 ? [sources] : []),
      );
    }
    // An SSH Computer's connection state changes in the pool, not on the
    // link channel this page follows, so the panel could keep saying Ready
    // after a connection succeeded or failed. A Chat that shows one reads the
    // list again when its action settles.
    const ranOnSsh = host.computers.takeSshAction(action);
    if (ranOnSsh || host.computers.showsSshComputer()) {
      void host.computers.refreshOpenComputers({ coalesce: true });
    }
  }
  if (event.kind === "neha.run.finished") {
    // RunFinished carries no Chat, so the page looks up the Chat it remembered
    // for the Run. Only the followed Run may settle the Chat on screen.
    if (!run) return;
    host.activity.forgetRunIntents(run);
    host.registry?.forgetExternalPageReads?.(run);
    // A Subagent's end retires its background line and nothing else. The
    // caller already removed the line; the title and ownership it kept must
    // not outlive the Run, and no Chat state may settle from a child's end.
    if (host.registry.isSubagent(run)) {
      host.activity.noteSubagentStatus(
        run,
        event.data.status === "failed"
          ? "failed"
          : event.data.status === "cancelled"
            ? "stopped"
            : "succeeded",
      );
      host.run.settle(run);
      // A Subagent's end takes the waits it asked for with it: its Card and
      // its identity leave before the background line does.
      forgetRunAttention(host.setChatState, run);
      host.groups.reconcileGroupAudience(run);
      host.registry.forgetSubagent(run);
      host.activity.forgetPlan(run);
      return;
    }
    host.groups.reconcileGroupAudience(run);
    // An Automation history row keeps its Run's later result. Refresh any
    // loaded history that contains this Run, including a quiet Watcher check.
    for (const [work, history] of Object.entries(host.chat.standing.history)) {
      if (
        history.some(
          (entry) =>
            (entry.outcome.kind === "started" || entry.outcome.kind === "checked") &&
            entry.outcome.run === run,
        )
      ) {
        void host.automation.loadHistory(work, true);
      }
    }
    if (retiredField("quiet", isBoolean) === true || host.run.isQuiet(run)) {
      host.run.unquiet(run);
      host.activity.forgetPlan(run);
      return;
    }
    host.scheduler.queueAttentionRefresh?.();
    const outcome = outcomeFrom(event.data);
    // Newer records carry the Usage sequence on the finished event. Older
    // records do not, and the finish event itself is the authoritative write.
    const usageSeq = retiredField("usage_seq", isString) ?? event.seq;
    const adopted = host.runUsage.adopt(run, usageSeq, usageFrom(event.data.usage));
    const usage = adopted.usage;
    if (host.run.isFollowing(run)) {
      host.run.finishFollowing(run, outcome, usage);
      host.scheduler.queueRefresh();
      notifyNextPromptRunFinished(host, event, run);
      return;
    }
    // A stop's answer may settle a predecessor before the record's end event
    // arrives; that event must not rebuild the stopped row from the followed
    // sibling's card. A Run the page already settled keeps its row.
    if (!host.run.isSettled(run)) {
      host.run.settle(run);
      host.run.settleChat(host.registry.chatOf(run), run, outcome, usage);
      // The Run's plan belongs to it and does not outlive it.
      host.activity.forgetPlan(run);
    }
    // A Run of this Bot ahead of ours may have ended and left a better place.
    const followed = host.run.followed();
    if (followed?.step === "queued") void host.run.refreshRunPlace(followed.run);
    else if (
      run ===
      newestRequestRun(
        host.chat.messages,
        () => host.accountId() ?? undefined,
        () => host.chat.activeGroup !== null,
      )
    )
      host.scheduler.queueRefresh();
    notifyNextPromptRunFinished(host, event, run);
    return;
  }
  if (event.kind === "neha.question.requested") {
    const question = questionRequested(event);
    if (!question) return;
    host.scheduler.queueAttentionRefresh?.();
    if (host.isBoardConversation(question.chat)) {
      host.setBoardContentEvents((count) => count + 1);
    }
    patchInactiveCache(host, question.chat);
    const own = question.acting === host.accountId();
    const direct = question.direct ?? own;
    // Only a direct (L1) responder enters the global attention identity.
    // A Group Question's request reaches every reader, but only the acting
    // User owns the Run it waits on; another direct reader (for example an
    // Owner covering an orphaned Run) answers without following that Run.
    if (direct) host.rememberAnswerable("questions", question.question, question.chat);
    if (!own) {
      showQuestion(host.setChatState, question);
      if (
        direct ||
        host.isGroupConversation(question.chat) ||
        host.isBoardConversation(question.chat)
      ) {
        host.scheduler.queueAttentionRefresh();
      }
      return;
    }
    // The acting User's own request is answerable now. The event already queued
    // a refresh for the authoritative waiting count; a Group or Board also
    // confirms it for the other readers.
    if (host.isGroupConversation(question.chat) || host.isBoardConversation(question.chat)) {
      host.scheduler.queueAttentionRefresh();
    }
    if (!host.registry.isSubagent(question.run) && host.background.isBackgroundRun(question.run)) {
      host.registry.markSubagent(question.run);
    }
    host.registry.noteRun(question.run, question.chat, question.bot);
    host.background.setBackgroundStatus(question.run, "waiting");
    host.background.holdChatRun(question.chat, question.run, "waiting");
    showQuestion(host.setChatState, question);
    host.attention.applyQuestionEvents();
    if (host.registry.isSubagent(question.run)) return;
    if (host.activeId() !== question.chat) return;
    if (host.run.isFollowing(question.run)) host.run.advanceRun(question.run, "waiting");
    else if (!host.run.followed()) host.run.followRun(question.run, "waiting");
    return;
  }
  if (event.kind === "neha.question.decided") {
    const id = typeof event.data.question === "string" ? event.data.question : null;
    const decision = questionDecision(event.data.decision);
    if (!id || !decision || !run) return;
    host.scheduler.queueAttentionRefresh();
    const target = chat ?? host.registry.chatOf(run) ?? host.chat.questions[id]?.chat ?? null;
    if (target !== null && host.isBoardConversation(target)) {
      host.setBoardContentEvents((count) => count + 1);
    }
    patchInactiveCache(host, target);
    host.forgetAnswerable("questions", id);
    host.attention.noteQuestionEvent(id, { seq: event.seq, decision });
    recordQuestion(host.setChatState, id, decision, event.seq);
    host.attention.applyQuestionEvents();
    host.background.setBackgroundStatus(run, "running");
    if (host.registry.isSubagent(run)) return;
    if (host.run.isFollowing(run)) host.run.resumeRun(run);
    return;
  }
  if (event.kind === "neha.question.expired") {
    const id = typeof event.data.question === "string" ? event.data.question : null;
    if (!id || !run) return;
    host.scheduler.queueAttentionRefresh();
    const target = chat ?? host.registry.chatOf(run) ?? host.chat.questions[id]?.chat ?? null;
    if (target !== null && host.isBoardConversation(target)) {
      host.setBoardContentEvents((count) => count + 1);
    }
    patchInactiveCache(host, target);
    host.forgetAnswerable("questions", id);
    host.attention.noteQuestionEvent(id, { seq: event.seq, expired: true });
    expireQuestion(host.setChatState, id, event.seq);
    host.attention.applyQuestionEvents();
    if (host.registry.isSubagent(run)) host.background.setBackgroundStatus(run, "running");
    if (host.run.isFollowing(run)) host.run.resumeRun(run);
    return;
  }
  if (event.kind === "neha.approval.expired") {
    const id = typeof event.data.approval === "string" ? event.data.approval : null;
    const conversation =
      "conversation" in event.data && typeof event.data.conversation === "string"
        ? event.data.conversation
        : null;
    if (!id) return;
    host.scheduler.queueAttentionRefresh();
    const waitedRun = run ?? approvalRunOf(host, id, conversation);
    host.forgetAnswerable("approvals", id);
    host.attention.noteApprovalEvent(id, { seq: event.seq, expired: true });
    expireApproval(host.setChatState, id, event.seq);
    host.attention.applyApprovalEvents();
    forgetAttention(host.setChatState, id);
    // An expired approval no longer holds its Run: the record resumes the Run
    // with the action skipped, so a Subagent's line follows it back to work.
    if (waitedRun) host.background.setBackgroundStatus(waitedRun, "running");
    const targetChat =
      conversation ??
      (chat && (host.isGroupConversation(chat) || host.isBoardConversation(chat))
        ? chat
        : waitedRun
          ? host.registry.chatOf(waitedRun)
          : undefined);
    patchInactiveCache(host, targetChat, (cache, conversationId) => {
      cache.patchApproval(conversationId, id, {
        expired: true,
        ...(event.seq ? { seq: event.seq } : {}),
      });
    });
    const group = targetChat && host.isGroupConversation(targetChat) ? targetChat : null;
    const board = targetChat && host.isBoardConversation(targetChat) ? targetChat : null;
    if (group) {
      host.groups.expireGroupApproval(id, group);
      void host.groups.refreshGroups({ coalesce: true });
      if (host.activeId() === group) host.scheduler.queueRefresh();
    } else if (board) {
      host.groups.expireGroupApproval(id, board);
      host.setBoardContentEvents((count) => count + 1);
    } else {
      for (const [bucket, cards] of Object.entries(host.chat.groupApprovals)) {
        if (cards.some((card) => card.approval === id)) {
          host.groups.expireGroupApproval(id, bucket);
          if (!host.isGroupConversation(bucket)) host.setBoardContentEvents((count) => count + 1);
        }
      }
    }
    if (waitedRun && host.run.isFollowing(waitedRun)) host.run.resumeRun(waitedRun);
    return;
  }
  if (event.kind === "neha.credential.expired") {
    const id = typeof event.data.request === "string" ? event.data.request : null;
    if (!id) return;
    host.scheduler.queueAttentionRefresh();
    const waitedRun = run ?? host.chat.requests[id]?.run ?? null;
    const target =
      chat ?? host.chat.requests[id]?.chat ?? (run ? host.registry.chatOf(run) : undefined) ?? null;
    if (target !== null && host.isBoardConversation(target)) {
      host.setBoardContentEvents((count) => count + 1);
    }
    patchInactiveCache(host, target, (cache, conversationId) => {
      cache.patchCredential(conversationId, id, {
        expired: true,
        ...(event.seq ? { seq: event.seq } : {}),
      });
    });
    host.forgetAnswerable("requests", id);
    host.vault.noteEvent(id, { seq: event.seq, expired: true });
    expireRequest(host.setChatState, id, event.seq);
    host.vault.applyRequestEvents();
    host.setChatState((draft) => {
      delete draft.requests[id];
    });
    if (waitedRun && host.run.isFollowing(waitedRun)) host.run.resumeRun(waitedRun);
    return;
  }
  if (event.kind === "neha.approval.requested") {
    host.scheduler.queueAttentionRefresh?.();
    const audience = approvalAudience(event);
    if (audience) {
      if (audience.action) host.activity?.noteApprovalWait?.(null, audience.action);
      host.groups.showGroupApproval(audience);
      if (audience.direct === true && audience.can_answer === true) {
        host.rememberAnswerable("approvals", audience.approval, audience.conversation);
      }
      if (host.isBoardConversation(audience.conversation)) {
        host.setBoardContentEvents((count) => count + 1);
      } else {
        patchInactiveCache(host, audience.conversation);
        // The Group's Waiting projection is the Space's, not this page's: read
        // it again so the roster, the header, and the Thread summaries follow
        // the audience Card without the acting User's private read.
        void host.groups.refreshGroups({ coalesce: true });
        if (host.activeId() === audience.conversation) host.scheduler.queueRefresh();
      }
      return;
    }
    const approval = approvalRequested(event);
    if (!approval) return;
    // The action this card waits for starts only after the User answers; mark
    // it so its Activity row starts a new group instead of folding into the
    // work that ran before the wait.
    host.activity?.noteApprovalWait?.(approval.run, approval.action);
    if (host.isBoardConversation(approval.chat)) {
      host.setBoardContentEvents((count) => count + 1);
    } else {
      patchInactiveCache(host, approval.chat);
    }
    if (!host.registry.isSubagent(approval.run) && host.background.isBackgroundRun(approval.run)) {
      host.registry.markSubagent(approval.run);
    }
    const title = host.registry.titleOf(approval.run);
    if (title) approval.subagent_title = title;
    if (
      (approval.reason === "review" || (approval.reason === "rule" && !approval.rule)) &&
      !approval.review_context
    ) {
      const reviewContext = host.registry.reviewContextOf?.(approval.run);
      if (reviewContext && (approval.reason === "review" || reviewContext !== "external_content")) {
        approval.review_context = reviewContext;
      }
    }
    host.registry.noteRun(approval.run, approval.chat, approval.bot);
    host.background.setBackgroundStatus(approval.run, "waiting");
    // A quiet Watcher check still shows an Approval the User must answer, but
    // it does not put the Chat into Working or Waiting state.
    if (!host.run.isQuiet(approval.run) && !host.registry.isSubagent(approval.run)) {
      host.background.holdChatRun(approval.chat, approval.run, "waiting");
    }
    // Every approval that waits is its own entry, wherever it runs.
    rememberAttention(host.setChatState, approval);
    host.rememberAnswerable("approvals", approval.approval, approval.chat);
    if (host.isGroupConversation(approval.chat)) {
      host.groups.showGroupApproval(approval);
      // Refresh the Group's approval list so the Space attaches the Thread
      // anchor (`approval.thread`) to the Acting User's complete Card.
      if (host.activeId() === approval.chat) host.scheduler.queueRefresh();
    }
    host.attention.applyApprovalEvents();
    if (host.activeId() !== approval.chat) return;
    if (!host.isGroupConversation(approval.chat)) showApproval(host.setChatState, approval);
    host.attention.applyApprovalEvents();
    // The Run stops here until the User answers, and no longer holds a place.
    if (!host.run.isQuiet(approval.run) && !host.registry.isSubagent(approval.run)) {
      if (host.run.isFollowing(approval.run)) host.run.advanceRun(approval.run, "waiting");
      else if (!host.run.followed()) host.run.followRun(approval.run, "waiting");
      else {
        const followed = host.run.followed();
        if (followed?.step === "queued") void host.run.refreshRunPlace(followed.run);
      }
    }
  }
  if (event.kind === "neha.approval.decided") {
    const approval = typeof event.data.approval === "string" ? event.data.approval : null;
    host.scheduler.queueAttentionRefresh();
    host.forgetAnswerable("approvals", approval);
    const audience = "conversation" in event.data ? event.data : null;
    const lasting =
      "lasting" in event.data && typeof event.data.lasting === "boolean"
        ? event.data.lasting
        : undefined;
    const conversation =
      audience && typeof audience.conversation === "string" ? audience.conversation : null;
    // The decision event carries the final edited draft values when the User
    // sent one. A decision without them keeps the card on its original draft.
    const decidedOutgoingDraft = readOutgoingDraftValues(
      (event.data as { outgoing_draft?: unknown }).outgoing_draft,
    );
    const rememberDecision = (decided: boolean, outgoingDraft?: OutgoingDraftValues) => {
      if (!approval) return;
      host.setChatState((draft) => {
        draft.approvalDecisions[approval] = {
          decided,
          ...(lasting === undefined ? {} : { lasting }),
          ...(outgoingDraft === undefined ? {} : { outgoingDraft }),
        };
      });
    };
    if (approval && audience && typeof audience.decided === "boolean") {
      rememberDecision(audience.decided, decidedOutgoingDraft);
      host.attention.noteApprovalEvent(approval, {
        seq: event.seq,
        decided: audience.decided,
        lasting,
        ...(decidedOutgoingDraft === undefined ? {} : { outgoingDraft: decidedOutgoingDraft }),
      });
      host.attention.applyApprovalEvents();
    }
    if (approval && conversation && typeof audience?.decided === "boolean") {
      // Another Group member's decision arrives as an audience-shaped event
      // with `run` stripped on the wire. Look up the acting user's local
      // Approval card before answering it so their followed Run still resumes
      // and resets its wait timer instead of sticking in "waiting".
      const waitedRun = run ?? approvalRunOf(host, approval, conversation);
      if (waitedRun && host.chat.pending[approval]) {
        host.attention.applyDecision(
          approval,
          waitedRun,
          audience.decided,
          event.seq,
          lasting,
          decidedOutgoingDraft,
        );
      } else {
        host.groups.answerGroupApproval(approval, audience.decided, decidedOutgoingDraft);
        if (waitedRun && host.run.isFollowing(waitedRun)) host.run.resumeRun(waitedRun);
      }
      if (waitedRun) {
        host.background.setBackgroundStatus(waitedRun, "running");
        if (!host.run.isQuiet(waitedRun) && !host.registry.isSubagent(waitedRun)) {
          host.background.holdChatRun(conversation, waitedRun, "running");
        }
      }
      forgetAttention(host.setChatState, approval);
      if (host.isBoardConversation(conversation)) {
        host.setBoardContentEvents((count) => count + 1);
      } else {
        patchInactiveCache(host, conversation, (cache, id) => {
          cache.patchApproval(id, approval, {
            decided: audience.decided,
            ...(lasting === undefined ? {} : { decidedLasting: lasting }),
            ...(event.seq ? { seq: event.seq } : {}),
          });
        });
        void host.groups.refreshGroups({ coalesce: true });
        if (host.activeId() === conversation) host.scheduler.queueRefresh();
      }
      return;
    }
    const decidedTarget =
      chat ??
      (run ? host.registry.chatOf(run) : undefined) ??
      (approval ? host.chat.pending[approval]?.chat : undefined) ??
      null;
    if (decidedTarget !== null && host.isBoardConversation(decidedTarget)) {
      host.setBoardContentEvents((count) => count + 1);
    }
    const allow = "allow" in event.data ? event.data.allow : null;
    if (approval && typeof allow === "boolean") {
      rememberDecision(allow === true, decidedOutgoingDraft);
      const patch = {
        decided: allow,
        ...(lasting === undefined ? {} : { decidedLasting: lasting }),
        ...(event.seq ? { seq: event.seq } : {}),
      };
      if (decidedTarget !== null) {
        patchInactiveCache(host, decidedTarget, (cache, id) => {
          cache.patchApproval(id, approval, patch);
        });
      } else {
        host.cache?.patchApprovalAcross(approval, patch);
      }
    }
    if (approval && run) {
      host.attention.applyDecision(
        approval,
        run,
        allow === true,
        event.seq,
        lasting,
        decidedOutgoingDraft,
      );
    }
    if (run) host.background.setBackgroundStatus(run, "running");
    // An answer, allowed or denied, lets its Run work again: a deny rejects
    // this one action and the Run continues without the User's consent. The
    // approval no longer waits either way.
    if (run) {
      const owner = host.registry.chatOf(run);
      if (owner && !host.run.isQuiet(run) && !host.registry.isSubagent(run)) {
        host.background.holdChatRun(owner, run, "running");
      }
    }
    forgetAttention(host.setChatState, approval);
    return;
  }
  // A wait ended and its Run works again: a User gave the screen back, or
  // answered the takeover request. The record names why, and the page does
  // not need the screen's own event to clear the Card.
  if (event.kind === "neha.run.resumed") {
    if (!run) return;
    host.scheduler.queueAttentionRefresh?.();
    host.forgetAnswerable("takeovers", run);
    host.resumeScreenWait(run);
    return;
  }
  // A Run stood aside for the User's screen, or its User answered the wait:
  // the page keeps the wait the record names and moves the Run's place with
  // it, so the Chat's mark and the takeover Card follow without a read.
  if (event.kind === "neha.run.waiting") {
    if (!run) return;
    if (host.registry.isSubagent(run)) {
      host.background.setBackgroundStatus(run, "waiting");
      return;
    }
    // The wait names no Chat, so only a Run the page already places, or the
    // Run it follows, has a Chat to show the wait in.
    const owner = host.registry.chatOf(run) ?? (host.run.isFollowing(run) ? host.activeId() : null);
    if (owner === null) return;
    host.registry.noteRun(run, owner, event.author.kind === "bot" ? event.author.id : null);
    const reason =
      event.data.reason === "control"
        ? "control"
        : event.data.reason === "control_request" || event.data.reason === "takeover"
          ? "control_request"
          : null;
    if (reason === null) return;
    if (event.data.answer === "not_now") {
      // The User declined: the Run continues without them.
      host.scheduler.queueAttentionRefresh?.();
      host.forgetAnswerable("takeovers", run);
      host.resumeScreenWait(run);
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
        : { reason: "control_request", text, answer, request };
    setWait(host.setChatState, run, wait);
    // The Space's attention list decides whether this takeover request is
    // answerable; the record event names it now and queues a waiting-count
    // refresh, while a Group or Board's debounced read confirms or withdraws
    // the identity.
    if (reason === "control_request") host.rememberAnswerable("takeovers", run, owner);
    else host.forgetAnswerable("takeovers", run);
    if (reason === "control_request") host.scheduler.queueAttentionRefresh?.();
    host.background.holdChatRun(owner, run, "waiting");
    if (host.activeId() === owner) {
      const current = host.chat.activeChat;
      if (current && current.active_run !== run) {
        host.updateChat({ activeChat: { ...current, active_run: run } });
      }
      // A followed Run that stands aside moves to its wait; a page that
      // followed nothing starts following the Run that stopped.
      if (host.run.followed()?.run === run) host.run.advanceRun(run, "waiting");
      else if (!host.run.followed()) host.run.followRun(run, "waiting");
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
      for (const [waitingRun, wait] of Object.entries(host.chat.waits)) {
        if (wait.reason !== "control") continue;
        const owner = host.registry.chatOf(waitingRun) ?? null;
        if (owner === null || (bot !== null && host.botOfChat(owner) !== bot)) continue;
        host.resumeScreenWait(waitingRun);
      }
    }
    return;
  }

  if (event.kind === "neha.vault.requested") {
    const request = vaultRequested(event);
    if (!request) return;
    if (request.thread == null) {
      const thread = host.registry.threadOf?.(request.run);
      if (thread) request.thread = thread;
    }
    if (host.isBoardConversation(request.chat)) {
      host.setBoardContentEvents((count) => count + 1);
    } else {
      patchInactiveCache(host, request.chat);
    }
    if (!host.registry.isSubagent(request.run) && host.background.isBackgroundRun(request.run)) {
      host.registry.markSubagent(request.run);
    }
    const subagent = host.registry.isSubagent(request.run);
    host.registry.noteRun(request.run, request.chat, request.bot);
    if (subagent) host.background.setBackgroundStatus(request.run, "waiting");
    host.background.holdChatRun(request.chat, request.run, "waiting");
    // Every credential request that waits is its own entry, wherever it runs.
    host.vault.noteVaultRequest(request);
    rememberRequest(host.setChatState, request);
    host.rememberAnswerable("requests", request.request, request.chat);
    host.vault.applyRequestEvents();
    if (subagent) {
      // A Subagent's own request still shows its Card where the User reads
      // the Chat, but it holds no place in the Chat's projection or Composer.
      if (request.chat === host.activeId()) {
        showCredential(host.setChatState, request);
        host.vault.applyRequestEvents();
      }
      return;
    }
    if (request.chat !== host.activeId()) return;
    showCredential(host.setChatState, request);
    host.vault.applyRequestEvents();
    // The Run stops here until the User answers, and no longer holds a place.
    if (host.run.isFollowing(request.run)) host.run.advanceRun(request.run, "waiting");
    else if (!host.run.followed()) host.run.followRun(request.run, "waiting");
    else {
      const followed = host.run.followed();
      if (followed?.step === "queued") void host.run.refreshRunPlace(followed.run);
    }
    return;
  }
  if (event.kind === "neha.vault.saved") {
    const request = typeof event.data.request === "string" ? event.data.request : null;
    if (request === null) {
      // An entry saved from the CLI answers no Card; the Settings list reads
      // the entry it added.
      void host.vault.refreshVault({ coalesce: true });
      return;
    }
    const target =
      chat ??
      host.chat.requests[request]?.chat ??
      (run ? host.registry.chatOf(run) : undefined) ??
      null;
    if (target !== null && host.isBoardConversation(target)) {
      host.setBoardContentEvents((count) => count + 1);
    }
    patchInactiveCache(host, target, (cache, id) => {
      cache.patchCredential(id, request, {
        saved: true,
        ...(event.seq ? { seq: event.seq } : {}),
      });
    });
    host.forgetAnswerable("requests", request);
    host.vault.noteEvent(request, { seq: event.seq, answer: "saved" });
    host.vault.applyCredentialAnswer(request, "saved", null, event.seq);
    host.vault.applyRequestEvents();
    void host.vault.refreshVault({ coalesce: true });
    return;
  }
  if (event.kind === "neha.vault.request_granted") {
    // A User granted a saved entry instead of filling one. The record event
    // names the request, the Run it releases, and the entry it chose.
    const data = event.data;
    const target =
      chat ?? host.chat.requests[data.request]?.chat ?? host.registry.chatOf(data.run) ?? null;
    if (target !== null && host.isBoardConversation(target)) {
      host.setBoardContentEvents((count) => count + 1);
    }
    patchInactiveCache(host, target, (cache, id) => {
      cache.patchCredential(id, data.request, {
        saved: false,
        declined: false,
        granted_entry: data.entry,
        ...(event.seq ? { seq: event.seq } : {}),
      });
    });
    host.forgetAnswerable("requests", data.request);
    host.vault.noteEvent(data.request, {
      seq: event.seq,
      answer: "granted",
      grantedEntry: data.entry,
    });
    host.vault.applyCredentialAnswer(data.request, "granted", data.run, event.seq, data.entry);
    host.vault.applyRequestEvents();
    // A persistent grant changes the entries' Bots; a one-Run grant only
    // the Run. Both keep the listing's last use current.
    void host.vault.refreshVault({ coalesce: true });
    return;
  }
  if (event.kind === "neha.vault.declined") {
    const request = typeof event.data.request === "string" ? event.data.request : null;
    if (request === null) return;
    const declinedRun = typeof event.data.run === "string" ? event.data.run : null;
    const target =
      chat ??
      host.chat.requests[request]?.chat ??
      (declinedRun ? host.registry.chatOf(declinedRun) : undefined) ??
      null;
    if (target !== null && host.isBoardConversation(target)) {
      host.setBoardContentEvents((count) => count + 1);
    }
    patchInactiveCache(host, target, (cache, id) => {
      cache.patchCredential(id, request, {
        saved: false,
        declined: true,
        ...(event.seq ? { seq: event.seq } : {}),
      });
    });
    host.forgetAnswerable("requests", request);
    host.vault.noteEvent(request, { seq: event.seq, answer: "declined" });
    host.vault.applyCredentialAnswer(request, "declined", declinedRun, event.seq);
    host.vault.applyRequestEvents();
    return;
  }
  if (event.kind === "neha.vault.removed") {
    // A removal, from this page or another client, changes the entries the
    // Settings section lists.
    void host.vault.refreshVault({ coalesce: true });
    return;
  }
  if (event.kind === "neha.vault.updated") {
    // A change to an entry, from this page or another client, reaches the
    // dialog the same way a removal does.
    void host.vault.refreshVault({ coalesce: true });
    return;
  }
  if (event.kind === "neha.vault.used") {
    // The Vault in Settings shows when a Bot last used an entry.
    if (host.settingsOpen()) void host.vault.refreshVault({ coalesce: true });
    return;
  }
  if (chat && host.activeId() === chat) {
    host.scheduler.queueRefresh();
  }
}

// Parses the Thread identifier a ProcessEvent wake recorded on its marker line.
function parseProcessWakeThread(origin: unknown, input: unknown): string | undefined {
  if (origin !== "process_event" || typeof input !== "string") return undefined;
  const firstLine = input.split("\n", 1)[0];
  if (!firstLine?.startsWith("[neha-wake] thread=")) return undefined;
  const thread = firstLine.slice("[neha-wake] thread=".length).trim();
  return thread.length > 0 ? thread : undefined;
}

// Whether a Group Run event was triggered directly by a root Message rather
// than a Thread reply, wake event, or Subagent delivery.
function isRootTriggeredRun(data: Record<string, unknown>, thread: string): boolean {
  const origin = data.origin;
  if (origin !== undefined && origin !== null && origin !== "user") return false;
  return typeof data.message === "string" && data.message === thread;
}

// Resolves a Group or Board Run's Thread from explicit fields, wake markers,
// anchor Messages, parent Runs, or the Group's active_runs projection.
function resolveContainerRunThread(
  host: RecordHost,
  chat: string,
  run: string,
  data: Record<string, unknown>,
  isBoard: boolean,
): string | undefined {
  const existing = host.registry.threadOf?.(run);
  if (existing) return existing;
  if (typeof data.thread_id === "string" && data.thread_id.length > 0) return data.thread_id;
  const wake = parseProcessWakeThread(data.origin, data.input);
  if (wake) return wake;
  if (typeof data.message === "string" && data.message.length > 0) {
    const noted = host.registry.threadOfMessage?.(data.message);
    if (noted) return noted;
    const anchor = host.chat.messages.find((message) => message.id === data.message);
    if (anchor) return anchor.thread_id ?? anchor.id;
  }
  if (typeof data.subagent_parent === "string" && data.subagent_parent.length > 0) {
    const parentThread = host.registry.threadOf?.(data.subagent_parent);
    if (parentThread) return parentThread;
  }
  if (isBoard) {
    // On a standalone Board, root Runs (such as `board_task` claims and draft
    // alignment Runs) carry no `thread_id` and anchor directly on the Task's
    // root Message (which is the Task's Thread id).
    if (
      typeof data.message === "string" &&
      data.message.length > 0 &&
      data.origin !== "process_event" &&
      data.origin !== "subagent" &&
      data.origin !== "subagent_delivery"
    ) {
      return data.message;
    }
    return undefined;
  }
  const group =
    host.chat.activeGroup?.id === chat
      ? host.chat.activeGroup
      : host.chat.groups.find((entry) => entry.id === chat);
  const summaryThread = group?.active_runs.find((entry) => entry.run === run)?.thread_id;
  return summaryThread ?? undefined;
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
