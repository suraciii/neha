import type { Accessor, Setter, StoreSetter } from "solid-js";
import { createEffect, createMemo, createSignal, untrack } from "solid-js";
import type {
  Account,
  Approval,
  ApprovalAudienceView,
  ApprovalMode,
  AutomationView,
  BoardView,
  Bot,
  BotPicture,
  CatalogVendor,
  Chat,
  Commands,
  Computer,
  ControlDecision,
  Conversation,
  Group,
  InFlightMode,
  Message,
  Model,
  NotificationScope,
  Provider,
  RecordEvent,
  ResponseMode,
  RunStatus,
  TaskView,
  ThreadSummary,
  VaultEntry,
  SubagentListItem as WireSubagentListItem,
  SubagentStopResult as WireSubagentStopResult,
} from "@/shared/api";
import { isGroup } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  clearQuotaDismissals,
  clearStoredDrafts,
  createConnectionUncertainty,
  persistDraft,
} from "@/shared/lib/browser";
import { approvalConversation } from "@/shared/lib/chat";
import {
  type AttentionLocalHandled,
  attentionId,
  attentionMemberIdentities,
  compareBotIds,
  isSoloOwnerContainer,
  orderBots,
  projectAttentionGroups,
} from "@/shared/lib/domain";
import { providerWriteError } from "@/shared/lib/errors";
import {
  type CustomProviderInput,
  customProviderArguments,
  type ProviderConnectInput,
  vendorConnectArguments,
} from "@/shared/lib/models";
import { compareSeq } from "@/shared/lib/primitives";
import { createAttentionRuntime } from "./attentionRuntime";
import { createAutomationRuntime } from "./automationRuntime";
import { createBackgroundProjection } from "./backgroundProjection";
import { createBotActions } from "./botActions";
import { createBotPage } from "./botPage";
import { createBotPageDeps } from "./botPageWiring";
import { createCalibrationRuntime } from "./calibrationRuntime";
import { createComposer } from "./composer";
import { createComputerInventory } from "./computerInventory";
import { createControlRuntime } from "./controlRuntime";
import { createConversationCache } from "./conversationCache";
import { createConversationRuntime } from "./conversationRuntime";
import { createDesktopNotifications } from "./desktopNotifications";
import {
  createDigestRuntime,
  type DigestRuntime,
  digestBatchReplaced,
  digestCardShouldShow,
} from "./digest";
import type { GroupEventHost } from "./groupEvents";
import { createGroupRuntime } from "./groupRuntime";
import { createNotificationMutes } from "./notifications";
import { createPaneHandoff } from "./paneHandoff";
import type { FrozenChat } from "./panes";
import { createPresenceReporter } from "./presence";
import {
  applyLocalAllThreadsRead,
  applyLocalConversationRead,
  applyLocalManualUnread,
  applyLocalThreadRead,
  applyReadStateSnapshot,
  applyRemoteReadStateChange,
  effectiveReadSeq,
  maxSeq,
  threadScopeKey,
} from "./readState";
import { handleRecordEvent as foldRecordEvent } from "./recordFold";
import type { RecordHost } from "./recordHost";
import { createRefreshScheduler } from "./refreshScheduler";
import { createLiveRetention } from "./retention";
import { createRunActivity } from "./runActivity";
import { createRunRegistry } from "./runRegistry";
import { createRunRuntime } from "./runRuntime";
import { createRuntimeEpochs } from "./runtimeEpochs";
import { createRunUsage } from "./runUsage";
import { createChatSelectors, isUnfinished } from "./selectors";
import type { AttentionIdentities, ChatState, DigestTrigger, SpacePolicyState } from "./store";
import {
  compareTimestamps,
  conversationLoadPatch,
  forgetRunAttention,
  hasActiveRuns,
  reconcileChatRuns,
  setDraft,
  setPreview,
  setWait,
  snapshotActiveRuns,
} from "./store";
import { createThreadCache } from "./threadCache";
import { createVaultRuntime } from "./vaultRuntime";
import { createWorkStopController } from "./workStop";

// The answer a full-access switch carries: the version of the risk the owner
// agreed to. A client that names an older one cannot widen a Bot's access.
const FULL_ACCESS_CONSENT = 1;

// How long an unexplained empty Work jobline may sit online before the page
// checks the Space once. It is a one-shot verification, never a poll.
const SHELL_WORK_CHECK_DELAY_MS = 8_000;

// The shell views the chat's route callbacks name.
export type ChatView = "chats" | "bot-overview" | "bots" | "board" | "all-tasks";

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
  remember: (screen: ChatRouteScreen, force?: boolean, replace?: boolean) => void;
  screenOf: (written: unknown) => WrittenScreen;
  setChatState: StoreSetter<ChatState>;
  setLibraryEvents: Setter<number>;
  setPeopleEvents: Setter<number>;
  setProviderEvents: Setter<number>;
  setComputerEvents: Setter<number>;
  setTaskEvents: Setter<number>;
  setBoardEvents: Setter<number>;
  setBoardContentEvents: Setter<number>;
  // The Settings dialog reads the saved rules again after another client's
  // rule change; a runtime built without Settings keeps the count local.
  setRuleEvents?: Setter<number>;
  // Re-reads the approval preferences after another client changed the
  // Space's review Model, so Approvals updates without a reload.
  refreshApprovalPreferences?: () => void;
  // Re-reads feature flags after a live Labs or role change.
  refreshFeatureFlags?: () => void;
  // Whether a conversation belongs to a standalone Board, so its Messages and
  // Files refresh the Board surfaces instead of a private Chat projection.
  isBoardConversation: (conversation: string) => boolean;
  // Known Boards and Tasks owned by the shell's Board store, used for native
  // notification titles, Board Task routing, and Board Task Run suppression.
  boards?: () => BoardView[];
  tasks?: () => TaskView[];
  // Whether a conversation (such as an archived standalone Board) is archived
  // and therefore excluded from the tab-title unread indicator.
  isArchivedConversation?: (conversation: string) => boolean;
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
  // Another shell overlay (the Board request inbox) covers the Chat surface.
  overlayOpen?: Accessor<boolean>;
  updateChat: (patch: Partial<ChatState>) => void;
  updateSettings: (patch: {
    managing?: boolean;
    manageError?: unknown;
    inFlightMode?: InFlightMode;
    approvalMode?: ApprovalMode;
    vaultStatus?: "loading" | Exclude<VaultRefreshResult, "superseded">;
    allowPersonalProviders?: boolean;
    automationsPaused?: boolean;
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
function _retiredField<T>(
  data: object,
  key: string,
  guard: (value: unknown) => value is T,
): T | null {
  const value = (data as Record<string, unknown>)[key];
  return guard(value) ? value : null;
}

const _isBoolean = (value: unknown): value is boolean => typeof value === "boolean";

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
    overlayOpen,
    updateChat,
    updateSettings,
    updateShell,
    view,
  } = deps;
  const setRuleEvents: Setter<number> = deps.setRuleEvents ?? (() => 0);
  const refreshApprovalPreferences = deps.refreshApprovalPreferences ?? (() => {});
  const refreshFeatureFlags = deps.refreshFeatureFlags ?? (() => {});

  const epochs = createRuntimeEpochs();
  // The bounded snapshots of Conversations the reader visited. The runtime
  // owns the one instance; it never lives at module scope.
  const conversationCache = createConversationCache();
  // The bounded snapshots of Group Threads, Group workspace lists, and Board
  // Task Threads. The runtime owns the one instance beside the Conversation
  // cache; resetSession() and dispose() clear both.
  const threadCache = createThreadCache();
  // The one read-only view of whether the page has confirmed it is out of
  // touch with the Space. The reconnect notice and the working projection
  // share this rule so they never disagree about when live work is uncertain.
  const connection = createConnectionUncertainty(commands);
  const connectionUncertain = () => connection.uncertain();

  const activeConversation = (): Conversation | null =>
    chatState.activeGroup ?? chatState.activeChat;

  // Authoritative reads are debounced; refreshActive and the record feed are
  // defined later, so the scheduler calls them through closures.
  const scheduler = createRefreshScheduler({
    epochs,
    activeConversation,
    refreshActive: (chat, generation, scope) => refreshActive(chat, generation, scope),
    queueCalibrate: () => record().queueCalibrate(),
  });
  // The single Primary Bot digest card. It lives in ChatState and is created
  // once the selectors below can count the waiting items; `sendMessage` and
  // the record feed reach it through this holder.
  let digestRuntime: DigestRuntime | null = null;
  let digestSignature = "";
  // The fingerprint of the current card the view reported in the ready main
  // Chat stream; keep-last only preserves a batch the User has already seen.
  const [digestShownFingerprint, setDigestShownFingerprint] = createSignal<string | null>(null, {
    ownedWrite: true,
  });

  // The Space's authoritative identity for one request: calibration writes the
  // whole table, a record event adds the one request the Space just sent, and
  // an answer or expiry takes it away. Ordinary projection reads never touch it.
  function rememberAnswerable(kind: keyof AttentionIdentities, id: string, conversation: string) {
    if (kind === "takeovers") takeover.bumpRevision(id);
    setChatState((draft) => {
      draft.attention[kind][id] = conversation;
    });
  }
  function forgetAnswerable(kind: keyof AttentionIdentities, id: string | null) {
    if (!id) return;
    if (kind === "takeovers") takeover.bumpRevision(id);
    setChatState((draft) => {
      delete draft.attention[kind][id];
    });
  }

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
  // The owner's first-use answer for the owner's own Computer sets that
  // machine's policy even in a shared container.
  const machineOwnerFirstUse = (card: Approval | ApprovalAudienceView): boolean =>
    "reason" in card &&
    (card.reason === "first_use_local" ||
      card.reason === "app_access" ||
      card.reason === "app_foreground") &&
    chatState.computers.some(
      (computer) => computer.id === card.computer && computer.owner === account()?.id,
    );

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

  const [activeThreadId, setActiveThreadIdSignal] = createSignal<string | null>(null);
  let groupStreamVisible = true;
  const [openReadSeq, setOpenReadSeq] = createSignal<{
    conversation: string;
    readSeq: string;
  } | null>(null);

  const notifications = createNotificationMutes({
    commands,
    account,
    listMutes: () => commands.command("notification_list"),
  });
  const hasDirectUnread = createMemo(() => {
    if (notifications.muted({ kind: "space" })) return false;
    for (const [convId, isUnread] of Object.entries(chatState.unread)) {
      if (!isUnread) continue;
      const group = chatState.groups.find((entry) => entry.id === convId);
      if (group?.archived === true) continue;
      if (deps.isArchivedConversation?.(convId) === true) continue;
      if (group || isGroupConversation(convId)) {
        if (notifications.muted({ kind: "group", group: convId })) continue;
      } else if (isBoardConversation(convId)) {
        if (notifications.muted({ kind: "board", board: convId })) continue;
      } else {
        const botId = chatState.chats.find((entry) => entry.id === convId)?.bot;
        if (botId !== undefined && notifications.muted({ kind: "bot", bot: botId })) continue;
      }
      return true;
    }
    return false;
  });
  const presence = createPresenceReporter({
    commands,
    activeId: visibleConversation,
    activeThread: activeThreadId,
  });
  const [mutesLoaded, setMutesLoaded] = createSignal(false);
  let readStateVersion = 0;
  let readStateLoaded = false;
  let inFlightReadState: { version: number; promise: Promise<void> } | null = null;
  let readStateRefreshTimer: number | null = null;
  const participatedThreads = new Set<string>();
  let participatedThreadsComplete = false;
  // Bumped whenever the participated set changes, so views that derive the
  // "mine" directory filter recompute after a read-state snapshot lands.
  const [participatedVersion, setParticipatedVersion] = createSignal(0);
  const lastSentReadSeq = new Map<string, string>();

  function noteParticipatedThread(conversationId: string, threadId: string): void {
    const key = threadScopeKey(conversationId, threadId);
    if (participatedThreads.has(key)) return;
    participatedThreads.add(key);
    setParticipatedVersion((value) => value + 1);
  }

  function participatesInThread(conversationId: string, threadId: string): boolean {
    return participatedThreads.has(threadScopeKey(conversationId, threadId));
  }

  // The Threads of one Conversation the signed-in User authored or replied to.
  // The server bounds the snapshot these come from.
  function participatedThreadIds(conversationId: string): string[] {
    participatedVersion();
    const prefix = `${conversationId}/`;
    const ids: string[] = [];
    for (const key of participatedThreads) {
      if (key.startsWith(prefix)) ids.push(key.slice(prefix.length));
    }
    return ids;
  }

  function noteGroupThreadsLoaded(groupId: string, summaries: readonly ThreadSummary[]): void {
    const selfId = account()?.id ?? null;
    if (selfId === null) return;
    let added = false;
    for (const summary of summaries) {
      const authored = summary.thread.author.kind === "user" && summary.thread.author.id === selfId;
      const replied = summary.thread.participants.some(
        (participant) => participant.kind === "user" && participant.id === selfId,
      );
      if (authored || replied) {
        const key = threadScopeKey(groupId, summary.thread.id);
        if (!participatedThreads.has(key)) {
          participatedThreads.add(key);
          added = true;
        }
      }
    }
    if (added) setParticipatedVersion((value) => value + 1);
  }

  async function loadReadState(): Promise<void> {
    if (commands.supportsReadState?.() !== true) {
      readStateLoaded = true;
      return;
    }
    if (inFlightReadState !== null && inFlightReadState.version === readStateVersion) {
      return inFlightReadState.promise;
    }
    const version = ++readStateVersion;
    const promise = (async () => {
      try {
        const snapshot = await commands.command("read_state_list");
        if (version !== readStateVersion) return;
        readStateLoaded = true;
        applyReadStateSnapshot(setChatState, snapshot);
        const listed = new Set(snapshot.conversations.map((conv) => conv.conversation));
        for (const key of [...participatedThreads]) {
          const sep = key.indexOf("/");
          const convId = sep > 0 ? key.slice(0, sep) : key;
          if (!listed.has(convId)) participatedThreads.delete(key);
        }
        for (const conv of snapshot.conversations) {
          for (const threadId of conv.participated_threads ?? []) {
            participatedThreads.add(threadScopeKey(conv.conversation, threadId));
          }
          if (conv.manual_unread) {
            lastSentReadSeq.delete(conv.conversation);
          } else if (conv.read_seq !== "0") {
            lastSentReadSeq.set(
              conv.conversation,
              maxSeq(lastSentReadSeq.get(conv.conversation), conv.read_seq),
            );
          }
        }
        participatedThreadsComplete = snapshot.participated_threads_complete === true;
        setParticipatedVersion((value) => value + 1);
      } catch {
        // Read state is additive; an older Space or transient error leaves
        // live-event unread tracking working cleanly.
      }
    })();
    inFlightReadState = { version, promise };
    try {
      await promise;
    } finally {
      if (inFlightReadState?.promise === promise) {
        inFlightReadState = null;
      }
    }
  }

  function clearReadStateRefresh(): void {
    if (readStateRefreshTimer !== null) {
      window.clearTimeout(readStateRefreshTimer);
      readStateRefreshTimer = null;
    }
  }

  function scheduleReadStateRefresh(): void {
    if (commands.supportsReadState?.() !== true) return;
    if (readStateRefreshTimer !== null) return;
    readStateRefreshTimer = window.setTimeout(() => {
      readStateRefreshTimer = null;
      void loadReadState();
    }, 250);
  }

  function setActiveThreadId(thread: string | null): void {
    if (untrack(activeThreadId) === thread) return;
    setActiveThreadIdSignal(thread);
    void presence.report(untrack(visibleConversation), thread);
  }

  function resetGroupStreamVisible(): void {
    groupStreamVisible = true;
  }

  function setGroupStreamVisible(visible: boolean): void {
    if (groupStreamVisible === visible) return;
    groupStreamVisible = visible;
    if (visible) {
      untrack(() => {
        const conv = visibleConversation();
        if (conv) flushVisibleMainRead(conv);
      });
    }
  }

  function captureOpenReadSeq(conversationId: string): void {
    const isGroup = isGroupConversation(conversationId);
    const hasUnreadBeforeOpen =
      chatState.mainUnread[conversationId] === true ||
      (chatState.chats.some((known) => known.id === conversationId) &&
        chatState.unread[conversationId] === true);
    const seq = effectiveReadSeq(chatState, conversationId);
    setOpenReadSeq(
      (hasUnreadBeforeOpen || isGroup) && seq !== "0"
        ? { conversation: conversationId, readSeq: seq }
        : null,
    );
  }

  function newestMainSeq(conversationId: string): string | null {
    let best: string | undefined = chatState.latestMainSeqs[conversationId];
    const mainUnreadSeq = chatState.mainUnreadSeq[conversationId];
    if (mainUnreadSeq) best = maxSeq(best, mainUnreadSeq);
    if (
      chatState.activeChat?.id === conversationId ||
      chatState.activeGroup?.id === conversationId
    ) {
      for (const message of chatState.messages) {
        if (message.seq === "optimistic") continue;
        if (
          chatState.activeGroup?.id === conversationId &&
          message.thread_id &&
          message.thread_id !== message.id
        ) {
          continue;
        }
        best = maxSeq(best, message.seq);
      }
    }
    return best && best !== "0" ? best : null;
  }

  function newestKnownSeq(conversationId: string): string | null {
    let best: string | undefined = chatState.latestSeqs[conversationId];
    const previewSeq = chatState.relevantPreviews[conversationId]?.seq;
    if (previewSeq) best = maxSeq(best, previewSeq);
    const threads = chatState.unreadThreads[conversationId];
    if (threads) {
      for (const item of Object.values(threads)) {
        best = maxSeq(best, item.latest_seq);
      }
    }
    if (
      chatState.activeChat?.id === conversationId ||
      chatState.activeGroup?.id === conversationId
    ) {
      for (const message of chatState.messages) {
        if (message.seq !== "optimistic") best = maxSeq(best, message.seq);
      }
    }
    return best && best !== "0" ? best : null;
  }

  function markConversationRead(conversationId: string, seq?: string | null): void {
    const hadManualUnread = chatState.manualUnread[conversationId] === true;
    if (hadManualUnread) lastSentReadSeq.delete(conversationId);
    applyLocalConversationRead(setChatState, conversationId, seq);
    if (seq && seq !== "optimistic" && commands.supportsReadState?.() === true) {
      const prevSent = lastSentReadSeq.get(conversationId);
      if (!hadManualUnread && prevSent !== undefined && compareSeq(seq, prevSent) <= 0) {
        return;
      }
      lastSentReadSeq.set(conversationId, maxSeq(prevSent, seq));
      void commands.command("read_mark", { conversation: conversationId, seq }).catch(() => {
        if (lastSentReadSeq.get(conversationId) === seq) {
          lastSentReadSeq.delete(conversationId);
        }
      });
    }
  }

  function markConversationAllRead(conversationId: string): void {
    const hasThreads = Object.keys(chatState.unreadThreads[conversationId] ?? {}).length > 0;
    const seq = newestKnownSeq(conversationId);
    const hadManual = chatState.manualUnread[conversationId] === true;
    if (hasThreads) markAllThreadsRead(conversationId);
    if (seq !== null) {
      markConversationRead(conversationId, seq);
    } else {
      applyLocalConversationRead(setChatState, conversationId);
      if (hadManual && commands.supportsReadState?.() === true) {
        void commands
          .command("read_mark_unread", { conversation: conversationId, unread: false })
          .catch(() => {});
      }
    }
  }

  function markThreadRead(conversationId: string, threadId: string, seq?: string | null): void {
    applyLocalThreadRead(setChatState, conversationId, threadId, seq);
    if (seq && seq !== "optimistic" && commands.supportsReadState?.() === true) {
      void commands
        .command("read_mark", { conversation: conversationId, thread: threadId, seq })
        .catch(() => {});
    }
  }

  function flushVisibleMainRead(conv: string): void {
    untrack(() => {
      if (typeof document !== "undefined" && document.visibilityState !== "visible") return;
      if (view() !== "chats") return;
      if (visibleConversation() !== conv) return;
      if (isGroupConversation(conv) && !groupStreamVisible) return;
      const mainSeq = newestMainSeq(conv);
      const effRead = effectiveReadSeq(chatState, conv);
      const hasMain = chatState.mainUnread[conv] === true;
      const hasManual = chatState.manualUnread[conv] === true;
      const hasNewerMain = mainSeq !== null && compareSeq(mainSeq, effRead) > 0;
      if (!hasMain && !hasManual && !hasNewerMain) return;
      captureOpenReadSeq(conv);
      pendingUnknownUnread.delete(conv);
      if (mainSeq !== null) {
        markConversationRead(conv, mainSeq);
      } else if (hasManual) {
        setManualUnread(conv, false);
      }
    });
  }

  function onVisibilityChange(): void {
    if (document.visibilityState !== "visible") return;
    const conv = untrack(visibleConversation);
    if (conv) flushVisibleMainRead(conv);
  }
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisibilityChange);
  }

  function setManualUnread(conversationId: string, unread: boolean): void {
    if (unread) lastSentReadSeq.delete(conversationId);
    applyLocalManualUnread(setChatState, conversationId, unread);
    if (commands.supportsReadState?.() === true) {
      void commands
        .command("read_mark_unread", { conversation: conversationId, unread })
        .catch(() => {});
    }
  }

  function markAllThreadsRead(conversationId: string): void {
    applyLocalAllThreadsRead(setChatState, conversationId);
    if (commands.supportsReadState?.() === true) {
      void commands
        .command("read_mark_all_threads", { conversation: conversationId })
        .catch(() => {});
    }
  }

  commands.onReadStateChanged = (change) => {
    if (!change.thread) {
      if (change.manual_unread) {
        lastSentReadSeq.delete(change.conversation);
      } else if (change.read_seq !== "0") {
        lastSentReadSeq.set(
          change.conversation,
          maxSeq(lastSentReadSeq.get(change.conversation), change.read_seq),
        );
      }
    }
    applyRemoteReadStateChange(setChatState, change);
  };
  const removeConnectionListener = commands.addConnectionListener?.((connected) => {
    presence.connectionChanged(connected);
    if (!connected) notifications.invalidate();
    if (connected && mutesLoaded()) {
      void Promise.all([notifications.loadMutes(), loadReadState()]);
    }
    digestRuntime?.connectionChanged(connected);
  });
  commands.onComputerChanged = (computer) => {
    computerChangeGeneration += 1;
    void refreshComputer(computer);
  };
  commands.onWindowPreviewsChanged = (run, previews) => {
    runActivity.noteWindowPreviews(run, previews);
  };
  // Opening a Conversation is a lease change of its own: report it now rather
  // than waiting for the next renewal tick.
  createEffect(
    () => [visibleConversation(), activeThreadId()] as const,
    ([conversation, thread]) => void presence.report(conversation, thread),
  );

  // The catalog belongs to first run, not to the shell's record: a slow or
  // failed directory read must not delay the workspace on a later reconnect.
  const [vendors, setVendors] = createSignal<CatalogVendor[]>([]);
  const [vendorsLoaded, setVendorsLoaded] = createSignal(false);
  // A Provider write owns this while the command and the workspace read that
  // follows it are in flight. The shell's busy flag belongs to reads and is
  // cleared by whichever read finishes; the form must not depend on it alone.
  const [providerWriting, setProviderWriting] = createSignal(false);
  let vendorsRead = false;
  const botPage = createBotPage(
    createBotPageDeps({
      commands,
      accountId: () => account()?.id ?? null,
      pageBot: () => chatState.pageBot,
      updateChat,
      updateSettings,
      updateShell,
      refreshBots: () => refreshBots(),
    }),
  );
  const { pageBotId } = botPage;
  // How many Page changes the record reported. A Page Card and an open Page
  // viewer re-read the Page they show when this moves, so another client's
  // save, rename, sharing change, or deletion reaches them without polling.
  // Every published Bot list snapshot moves this. A write can tell whether a
  // newer roster read answered while its own read failed.
  const [botsGeneration, setBotsGeneration] = createSignal(0);
  const [pageEvents, setPageEvents] = createSignal(0);
  // How many Run or wait events the record reported. The active-work reads
  // refresh on this tick so a queued, waiting, or finished Run updates the
  // overview, queue row, and shared worklist without polling.
  const [runEvents, setRunEvents] = createSignal(0);
  // A Vault write or grant: the Credential Cards and the Vault workspace read
  // the entries again, wherever they are open.
  const [vaultEvents, setVaultEvents] = createSignal(0);
  // How many Files the record reported. A Bot's Library re-reads when this
  // moves, so a File the Bot delivers while the Library is open appears
  // without polling; the open Chat keeps refreshing as it always did.
  const [fileEvents, setFileEvents] = createSignal(0);
  const automation = createAutomationRuntime({
    commands,
    chatState,
    setChatState,
    pageBotId,
  });
  // The Card the User asked to see, an approval or a credential request, so its
  // Chat scrolls to it and gives it focus.
  const [focus, setFocus] = createSignal<string | null>(null);
  // The Message a notification named, in the Chat it opened.
  const [focusMessage, setFocusMessage] = createSignal<string | null>(null);
  // Run -> the Computer whose locked desktop refused an action of that Run.
  // The Chat's unlock hint reads this beside the latest Bot Message; it is
  // page state, not a record field, and resets with the session.
  const [desktopRefusals, setDesktopRefusals] = createSignal<Readonly<Record<string, string>>>({});
  function noteDesktopRefusal(run: string, computer: string) {
    setDesktopRefusals((current) => {
      if (current[run] === computer) return current;
      const next = { ...current, [run]: computer };
      const keys = Object.keys(next);
      if (keys.length > 100) delete next[keys[0]!];
      return next;
    });
  }
  // A one-time request to focus the Composer after a Chat opens, bound to the
  // Chat that asked for it so a late answer cannot steal focus elsewhere.
  const [composerFocus, setComposerFocus] = createSignal<{ chat: string; request: number } | null>(
    null,
  );
  let composerFocusSerial = 0;
  function requestComposerFocus(chat: string) {
    composerFocusSerial += 1;
    setComposerFocus({ chat, request: composerFocusSerial });
  }
  function clearComposerFocus() {
    setComposerFocus((current) => (current === null ? current : null));
  }
  function consumeComposerFocus(request: number) {
    setComposerFocus((current) => (current?.request === request ? null : current));
  }
  // The first signed-in paint waits only until the workspace names its initial
  // Conversation. Message, Card, and Run reads may still be in flight behind a
  // loading Chat; they must not hold the whole client on the Boot surface.
  let initialOpenReady: (() => void) | null = null;
  function beginInitialOpen(callback: () => void) {
    initialOpenReady = callback;
  }
  function finishInitialOpen() {
    const callback = initialOpenReady;
    initialOpenReady = null;
    callback?.();
  }
  createEffect(
    () => ({
      key: `${view()}|${settingsOpen()}|${searchOpen()}|${overlayOpen?.() === true}`,
      clearComposerFocus:
        view() !== "chats" || settingsOpen() || searchOpen() || overlayOpen?.() === true,
    }),
    (next, previous) => {
      if (previous === undefined || next.key === previous.key) return;
      epochs.bumpNavigation();
      if (next.clearComposerFocus) clearComposerFocus();
    },
  );
  let computerChangeGeneration = 0;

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
  const registry = createRunRegistry();
  // The page keeps calling the registry's Run bookkeeping by name.
  const { noteRun, isSubagent: isSubagentRun, forgetSubagent: forgetSubagentRun } = registry;

  const background = createBackgroundProjection({
    chat: chatState,
    setChatState,
    updateChat,
    registry,
    accountId: () => account()?.id ?? null,
    applyGroupActivity: (run, update) => applyGroupActivity(run, update),
  });
  const { seedBackground, isBackgroundRun, setBackgroundStatus, holdChatRun } = background;

  const computers = createComputerInventory({
    commands,
    chat: chatState,
    updateChat,
    accountId: () => account()?.id ?? null,
    readComputers: () => deps.readComputers(),
    pageBotId,
    invalidateBotReads: () => botPage.invalidateBotReads(),
    reloadPageBot: (bot) => botPage.reloadPageBot(bot),
    computerChangeGeneration: () => computerChangeGeneration,
  });
  const { refreshComputers, refreshOpenComputers, refreshAfterResume, refreshComputer } = computers;

  const desktop = createDesktopNotifications({
    accountId: () => account()?.id ?? null,
    bots: () => chatState.bots,
    chats: () => chatState.chats,
    groups: () => chatState.groups,
    boards: deps.boards,
    tasks: deps.tasks,
    users: () => chatState.users,
    chatOf: registry.chatOf,
    botOf: registry.botOf,
    botOfChat,
    threadOf: registry.threadOf,
    isRootRun: registry.isRootRun,
    threadOfMessage: registry.threadOfMessage,
    activeConversation: visibleConversation,
    activeThread: activeThreadId,
    isSubagent: isSubagentRun,
    isQuiet: (run) => runRuntime.isQuiet(run),
    isTaskBoundRun: (run) =>
      registry.isTaskBoundRun(run) ||
      (deps.tasks?.().some((task) => task.active_run === run) ?? false),
    originOf: (run) => registry.originOf?.(run),
    hasPendingFollowUp: (run) => {
      const chat = registry.chatOf(run);
      if (chat === undefined) return false;
      const known =
        chatState.chats.find((entry) => entry.id === chat) ??
        (chatState.activeChat?.id === chat ? chatState.activeChat : null);
      return (known?.background ?? []).some(
        (item) => item.status === "running" || item.status === "queued",
      );
    },
    muted: (scope) => notifications.muted(scope),
  });

  const takeover = createControlRuntime({
    commands,
    epochs,
    chat: chatState,
    activeId,
    accountId: () => account()?.id ?? null,
    updateChat,
    updateShell,
    chatOf: registry.chatOf,
    rememberAnswerable: (id, conversation) => rememberAnswerable("takeovers", id, conversation),
    forgetAnswerable: (id) => forgetAnswerable("takeovers", id),
    setWait: (run, waiting) => setWait(setChatState, run, waiting),
    holdChatRun,
    resumeScreenWait,
  });
  const {
    screenOpen,
    setScreenOpen,
    screenState,
    reportScreenState,
    clearScreenState,
    controlRequestClaim,
    setControlRequestClaim,
    controlRequestIntent,
    clearControlRequestIntent,
    decideControlRequest,
    cancelControlRequest,
  } = takeover;

  const vault = createVaultRuntime({
    commands,
    epochs,
    chat: chatState,
    setChatState,
    updateChat,
    updateShell,
    updateSettings,
    adoptEntries: adoptVaultEntries,
    chatOf: registry.chatOf,
    isSettled: (run) => runRuntime.isSettled(run),
    isFollowing: (run) => isFollowing(run),
    holdChatRun,
    resumeRun: (run) => resumeRun(run),
  });
  const {
    readChatVault,
    adoptVault,
    noteVaultRequest,
    applyRequestEvents,
    pruneCalibrationRequests,
    refreshVault,
    saveCredential,
    grantCredential,
    declineCredential,
  } = vault;

  const attention = createAttentionRuntime({
    commands,
    epochs,
    chat: chatState,
    setChatState,
    updateChat,
    updateShell,
    isGroupConversation: (id) => isGroupConversation(id),
    lastingAllowed: (card) =>
      lastsInConversation(approvalConversation(card)) || machineOwnerFirstUse(card),
    answerGroupApproval: (approval, allowed) => answerGroupApproval(approval, allowed),
    isFollowing: (run) => isFollowing(run),
    resumeRun: (run) => resumeRun(run),
    accountId: () => account()?.id ?? null,
    runRegistry: registry,
  });
  const {
    readQuestions,
    adoptQuestions,
    applyApprovalEvents,
    decideApproval,
    decideQuestion,
    allowAllApprovals,
  } = attention;

  // The Space owns counting; this ledger only decides which authoritative
  // whole-Run total is newest and preserves it for duplicate cancelled reads.
  const retention = createLiveRetention();
  const runActivity = createRunActivity({
    activeId,
    runChatOf: (run) => registry.chatOf(run),
    runThreadOf: (run) => registry.threadOf(run),
    botOf: (run) => registry.botOf(run),
    actingOf: (run) => registry.actingOf(run),
    usageOf: (run) => acceptedUsage(run),
  });
  const {
    activity,
    groupActivities,
    stoppedActivity,
    threadStopped,
    noteThreadStopped,
    retireThreadStopped,
    retireThreadStoppedForBot,
    plans,
    setActivity,
    setGroupActivities,
    setStoppedActivity,
    updateGroupActivity: applyGroupActivity,
    planOf,
    beginPlanRead,
    applyPlanRead,
    forgetPlan,
    cachedActionIntent,
    adoptUsage,
    clearGroupActivities,
    reset,
  } = runActivity;

  const runUsage = createRunUsage({
    commands,
    epochs,
    adoptUsage,
  });
  const { acceptedUsage } = runUsage;

  const runRuntime = createRunRuntime({
    commands,
    epochs,
    chat: chatState,
    setChatState,
    updateChat,
    updateShell,
    activeId,
    activeConversation,
    accountId: () => account()?.id ?? null,
    registry,
    isSubagentRun,
    forgetSubagentRun,
    planOf,
    beginPlanRead,
    applyPlanRead,
    forgetPlan,
    cachedActionIntent,
    noteDesktopRefusal,
    recordProcessLabel: runActivity.recordProcessLabel,
    forgetRunProcessLabels: runActivity.forgetRunProcessLabels,
    attachRunState: runActivity.attachRunState,
    noteStartedAt: runActivity.noteStartedAt,
    noteWaiting: runActivity.noteWaiting,
    startedAtOf: runActivity.startedAtOf,
    restoreWindowPreviews: runActivity.restoreWindowPreviews,
    windowPreviewRevision: runActivity.windowPreviewRevision,
    setActivity,
    setStoppedActivity,
    noteThreadStopped,
    retireThreadStopped,
    activity,
    stoppedActivity,
    plans,
    groupActivities,
    setGroupActivities,
    updateGroupActivity: applyGroupActivity,
    holdChatRun,
    acceptedUsage,
    queueRefresh: () => scheduler.queueRefresh(),
    queueCalibrate: () => record().queueCalibrate(),
    retention,
    readChatVault,
    applyRequestEvents: () => applyRequestEvents(),
    noteThreads: (messages) => noteThreads(messages),
    runUsage,
    isBackgroundRun,
  });
  const {
    settleCurrentRun,
    isFollowing,
    workingPredecessor,
    followRun,
    advanceRun,
    resumeRun,
    clearFollowed,
    followNamed,
    stopRun,
    cancelQueuedRun,
    restoreRun,
    refreshActive,
    isCurrentChat,
  } = runRuntime;

  // The work row's Stop ends the click-time snapshot of this Conversation's
  // background work, after the existing main-lane stop and its cascade.
  const workStop = createWorkStopController({
    stopSubagent: async (subagent) => {
      const item = chatState.activeChat?.background?.find((known) => known.subagent === subagent);
      const answer = await stopSubagent(commands, subagent);
      const runs = answer.runs ?? (item === undefined ? [] : [item.run]);
      if (item !== undefined) forgetRunAttention(setChatState, item.run, runs);
      return answer;
    },
    scopeKey: () => activeId() ?? "",
    background: () => (chatState.activeGroup ? undefined : chatState.activeChat?.background),
    mainRuns: () => {
      if (chatState.activeGroup) return [];
      const target = runRuntime.stopTarget();
      return target === null ? [] : [target];
    },
    stopMain: (run) => stopRun(run),
    refresh: async () => {
      const chatId = activeId();
      if (!chatId || chatState.activeGroup) return [];
      const list = await commands.command("chat_list");
      const fresh = list.find((known) => known.id === chatId);
      const background = fresh?.background ?? [];
      if (chatState.activeChat?.id === chatId) {
        seedBackground(chatId, background);
        updateChat({
          activeChat: { ...chatState.activeChat, background },
          chats: chatState.chats.map((known) =>
            known.id === chatId ? { ...known, background } : known,
          ),
        });
      }
      return background;
    },
  });

  // Window-preview frames are ephemeral. A replacement socket cannot replay
  // the ones missed while it was down, so a reconnect re-reads the active Run
  // and merges its snapshot without replacing newer live metadata.
  const removePreviewReconnectListener = commands.addConnectionListener?.((connected) => {
    if (!connected || (commands.connectionRevision?.() ?? 0) <= 1) return;
    if (commands.supportsWindowPreviews?.() !== true) return;
    const chat = activeConversation();
    if (chat) void runRuntime.refreshActive(chat, epochs.run(), { run: true });
  });

  const composer = createComposer({
    commands,
    epochs,
    chat: chatState,
    setChatState,
    updateChat,
    updateShell,
    activeConversation,
    isCurrentChat,
    accountId: () => account()?.id ?? null,
    noteRun,
    setThread: registry.setThread,
    noteRootRun: registry.noteRootRun,
    isFollowing,
    advanceRun,
    followRun,
    isSettled: runRuntime.isSettled,
    followed: runRuntime.followed,
    queueRefresh: () => scheduler.queueRefresh(),
    refreshActive,
    markDirty: (chat) => conversationCache.markDirty(chat),
  });
  // The reader's next Message ends the stopped row the Chat still carries.
  // Clear it before the send awaits its answer: a Run the reader stops while
  // this Message is on its way must keep its row after the answer lands.
  // A send the composer refuses before anything leaves (no Chat, nothing to
  // send, no Bot to answer, or one already in flight) leaves the row alone.
  const sendMessage: typeof composer.sendMessage = (...args) => {
    const [text, file, route] = args;
    const chat = activeConversation();
    const yielding: string[] = [];
    if (
      chat !== null &&
      !chatState.submitting &&
      (text !== "" || file !== null) &&
      (isGroup(chat) || chatState.activeBot)
    ) {
      setStoppedActivity(null);
      // Mark any active Run whose Bot is currently waiting in the Hosted
      // Computer queue so the cancelled end committed alongside this send
      // retires quietly instead of flashing a "Stopped" row. In a Group,
      // scope to the target Thread (and explicit mentions, if any) so sibling
      // Threads are never suppressed.
      const queuedComputers = new Set(
        chatState.computers
          .filter((computer) => computer.kind === "hosted" && computer.queued)
          .map((computer) => computer.id),
      );
      if (queuedComputers.size > 0) {
        const replyTo = route?.replyTo ?? null;
        const replied = replyTo
          ? chatState.messages.find((message) => message.id === replyTo)
          : null;
        const targetThread = isGroup(chat)
          ? (route?.thread ?? replied?.thread_id ?? replied?.id ?? replyTo)
          : null;
        const mentionedBots =
          isGroup(chat) && !route?.allBots && (route?.mentions?.length ?? 0) > 0
            ? new Set(route?.mentions)
            : null;
        const candidates = new Set<string>(Object.keys(chatState.runs[chat.id]?.active ?? {}));
        const current = runRuntime.followed()?.run;
        if (current) candidates.add(current);
        for (const run of candidates) {
          if (isGroup(chat)) {
            if (!targetThread) continue;
            const runThread = registry.threadOf(run);
            if (runThread !== targetThread) continue;
          }
          const botId =
            registry.botOf(run) ?? (isGroup(chat) ? null : (chatState.activeBot?.id ?? null));
          if (mentionedBots && (!botId || !mentionedBots.has(botId))) continue;
          const bot = botId ? chatState.bots.find((entry) => entry.id === botId) : null;
          if (bot?.computer && queuedComputers.has(bot.computer)) {
            runRuntime.noteYieldingRun(run);
            yielding.push(run);
          }
        }
      }
    }
    if (chat !== null && text.trim() !== "") digestRuntime?.noteUserMessage(text);
    const pending = composer.sendMessage(...args);
    if (yielding.length === 0) return pending;
    return pending.then(
      (outcome) => {
        if (outcome !== "sent") {
          for (const run of yielding) runRuntime.clearYieldingRun(run);
        }
        return outcome;
      },
      (error) => {
        for (const run of yielding) runRuntime.clearYieldingRun(run);
        throw error;
      },
    );
  };

  // Reads the open Conversation's record again for a caller that keeps no
  // access to the scheduler: a Message whose send receipt was lost asks the
  // record through this, so the composer's status check is a real read.
  async function refreshConversation(): Promise<void> {
    const chat = activeConversation();
    if (!chat) return;
    await runRuntime.refreshActive(chat, epochs.run());
  }

  const bots = createBotActions({
    commands,
    epochs,
    chat: chatState,
    setChatState,
    updateChat,
    updateShell,
    accountId: () => account()?.id ?? null,
    providers,
    bumpBotsGeneration: () => setBotsGeneration((count) => count + 1),
    publishChatList,
    restoreActiveBot,
    seedChats,
    setView,
    remember,
    selectChat: (chat) => selectChat(chat),
    isMobile,
    view,
    settingsOpen,
    searchOpen,
    pageBotId,
    updateBot: (patch, options) => botPage.updateBot(patch, options),
    closeBotPage: () => closeBotPage(),
    reloadPageBot: (bot) => botPage.reloadPageBot(bot),
    refreshGroups: () => refreshGroups(),
    setPageEvents,
    setBoardEvents,
    backToList: () => backToList(),
    openBotChat: (bot) => openBotChat(bot),
    retireActiveChat: () => retireActiveChat(),
    setScreenOpen: (open) => takeover.setScreenOpen(open),
  });
  const {
    createBot,
    importBotTemplate,
    openImportedBot,
    refreshBots,
    deleteBot,
    saveBotDescription,
    saveBotInstructions,
    saveBotModel,
  } = bots;

  const conversation = createConversationRuntime({
    commands,
    accountId: () => account()?.id ?? "",
    epochs,
    chat: chatState,
    setChatState,
    updateChat,
    updateShell,
    activeConversation,
    activeId,
    isCurrentChat,
    isMobile,
    remember,
    screenOf,
    setView,
    handOffChat: (chat) => paneHandoff.handOffChat(chat),
    dropFollowed: runRuntime.dropFollowed,
    clearFollowed,
    followedRun: () => runRuntime.followed()?.run ?? null,
    clearGroupActivities,
    isSettled: (run) => runRuntime.isSettled(run),
    clearUsage: () => runUsage.clear(),
    clearActivities: reset,
    forgetChat: (chat) => retention.forgetChat(chat),
    noteConversationRead: (chat) => pendingUnknownUnread.delete(chat),
    captureOpenReadSeq,
    markConversationRead,
    setManualUnread,
    isGroupStreamVisible: () => groupStreamVisible,
    resetGroupStreamVisible,
    finishInitialOpen,
    setFocus,
    setFocusMessage,
    readQuestions,
    readChatVault,
    adoptQuestions,
    applyApprovalEvents,
    applyRequestEvents,
    noteThreads: (messages) => noteThreads(messages),
    setThread: registry.setThread,
    seedBackground,
    seedChats: (chats) => seedChats(chats),
    attachCards: (messages) => retention.attachCards(messages),
    withCards: (chat, messages) => retention.withCards(chat, messages),
    refreshOpenComputers,
    refreshComputers,
    isBoardConversation: (id) => isBoardConversation(id),
    refreshBots,
    refreshGroups: () => refreshGroups({ coalesce: true }),
    reconnectNow: () => commands.reconnectNow?.(),
    isSubagentRun,
    noteRun,
    holdChatRun,
    restoreRun,
    refreshActive,
    settleCurrentRun,
    computerChangeGeneration: () => computerChangeGeneration,
    cache: conversationCache,
    evictThreadCache: (conversationId) => {
      threadCache.evictGroup(conversationId);
      threadCache.evictThreadsByConversation(conversationId);
    },
    captureActivity: () => ({ activity: activity(), stoppedActivity: stoppedActivity() }),
    restoreActivitySnapshot: (nextActivity, nextStopped) => {
      setActivity(nextActivity);
      setStoppedActivity(nextStopped);
    },
    followCachedRun: (run, step, startedAt) =>
      followRun(run, step, undefined, startedAt ?? undefined),
    focus: () => focus(),
    focusMessage: () => focusMessage(),
    requestComposerFocus: (chat) => {
      if (view() !== "chats" || settingsOpen() || searchOpen() || overlayOpen?.() === true) return;
      requestComposerFocus(chat);
    },
    clearComposerFocus,
  });
  const {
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
  } = conversation;

  // Retries the open Conversation's first read: a backoff is flushed first so
  // the re-read rides a live connection instead of waiting out its timer.
  function retryConversation(): Promise<void> {
    const current = activeConversation();
    if (!current) return Promise.resolve();
    commands.reconnectNow?.();
    return selectConversation(current);
  }

  // Re-reads the current Conversation after the connection notice's Retry
  // already woke the socket: a ready Conversation refreshes silently, while a
  // cold one starts a fresh read.
  function reloadAfterReconnect(): Promise<void> {
    const current = activeConversation();
    if (!current) return Promise.resolve();
    if (chatState.conversationLoadState === "ready") {
      if (chatState.conversationRevalidating) return Promise.resolve();
      return retryConversationRefresh(false);
    }
    return selectConversation(current);
  }

  // Withdraws a takeover acceptance when the page cannot reach the Bot's
  // Chat, so the Run resumes instead of waiting for a claim this page cannot
  // make. A failed withdrawal is reported by the caller's own error.
  async function withdrawSheetControlRequest(run: string, request: string): Promise<void> {
    try {
      const decision = await commands.command("control_decide", {
        run,
        request,
        take_control: false,
      });
      takeover.applyControlRequestState(run, decision);
    } catch {
      // The handoff error below is the one the User can act on.
    }
  }

  // Completes an acceptance the attention sheet already sent: only a request
  // the Space still held for control can hand the page to the Bot's Chat and
  // enter the Chat's own screen-claim state. A stale or already-resolved
  // answer changes nothing here; a failed handoff withdraws the acceptance so
  // the Run does not stay waiting for a claim the page never made.
  async function openControlRequest(
    botId: string,
    run: string,
    request: string,
    decision: ControlDecision,
  ): Promise<void> {
    if (decision.run !== run || decision.status !== "taking_control") {
      takeover.applyControlRequestState(run, decision);
      const stale = decision.status === "stale_request" || decision.status === "already_resolved";
      throw { key: stale ? "chat.controlRequest.stale" : "chat.controlRequest.unavailable" };
    }
    const bot = chatState.bots.find((known) => known.id === botId);
    if (!bot) {
      await withdrawSheetControlRequest(run, request);
      throw { key: "chat.controlRequest.unavailable" };
    }
    let opened = false;
    try {
      // Replace the sheet's history entry on a phone: Back from the claimed
      // Chat must not land on the waiting sheet the User just answered.
      await openBotChat(bot, { replace: true });
      // A failed read leaves the Chat selected and reports it in the shell
      // error; treat that as a failed handoff rather than claiming its screen.
      opened =
        chatState.activeChat?.bot === bot.id &&
        errorText() === null &&
        chatState.conversationRefreshFailed !== true;
    } catch (reason) {
      await withdrawSheetControlRequest(run, request);
      throw reason instanceof Error ? reason : { key: "chat.controlRequest.unavailable" };
    }
    if (!opened) {
      await withdrawSheetControlRequest(run, request);
      throw { key: "chat.controlRequest.unavailable" };
    }
    takeover.setControlRequestIntent({ run, request });
    takeover.applyControlRequestState(run, decision);
    takeover.setControlRequestClaim(true);
    takeover.setScreenOpen(true);
  }

  function evictMissingGroups(readableGroupIds: readonly string[]): void {
    conversationCache.evictMissing("group", readableGroupIds);
    threadCache.evictMissingGroups(readableGroupIds);
    threadCache.evictMissingThreads("group", readableGroupIds);
  }

  const calibration = createCalibrationRuntime({
    commands,
    epochs,
    chat: chatState,
    setChatState,
    updateChat,
    isBoardConversation,
    readsConversation,
    publishChatList,
    evictMissingGroups,
    restoreActiveBot,
    seedGroups: (groups) => seedGroups(groups),
    seedChat: (chat) => registry.seed(chat),
    pendingUnknownUnread: () => pendingUnknownUnread,
    clearPendingUnknownUnread: () => pendingUnknownUnread.clear(),
    isSettled: runRuntime.isSettled,
    noteRun,
    setThread: registry.setThread,
    isSubagentRun,
    controlRequestRevision: () => takeover.revision(),
    controlRequestRevisionOf: (run) => takeover.revisionOf(run),
    vaultRevisionOf: (id) => vault.revisionOf(id),
    vaultAnswered: (id) => vault.isAnswered(id),
    readVault: () => vault.readVault(),
    captureAttentionProjection: notifications.captureAttentionProjection,
    commitAttentionProjection: notifications.commitAttentionProjection,
    requeueAttention: () => scheduler.queueAttentionRefresh(),
    attentionUnsupported: () => scheduler.attentionUnsupported(),
    markAttentionUnsupported: () => scheduler.markAttentionUnsupported(),
    applyApprovalEvents: () => applyApprovalEvents(),
    applyRequestEvents: () => applyRequestEvents(),
    adoptVault: (list) => adoptVault(list),
    pruneCalibrationRequests: (waiting, sent) => pruneCalibrationRequests(waiting, sent),
    noteVaultRequest: (request) => noteVaultRequest(request),
    activeConversation,
    refreshActive,
    followNamed: (run) => followNamed(run),
    clearFollowed: () => clearFollowed(),
    followedRun: () => runRuntime.followed()?.run ?? null,
    clearGroupActivities,
  });
  const { calibrate, reconcileRunsFromLists } = calibration;

  const groups = createGroupRuntime({
    commands,
    chat: chatState,
    setChatState,
    updateChat,
    updateShell,
    accountId: () => account()?.id ?? null,
    chatOf: registry.chatOf,
    seedGroups: (list) => seedGroups(list),
    evictMissingGroups,
    backToList: () => backToList(),
    retireActiveChat: () => retireActiveChat(),
    selectGroup: (group) => selectGroup(group),
    forgetGroup: (id) => forgetGroup(id),
    noteRun,
    setThread: registry.setThread,
    acceptedUsage: (run) => acceptedUsage(run),
    setGroupActivities,
    applyApprovalEvents: () => applyApprovalEvents(),
    readQuestions: (conversation) => readQuestions(conversation),
    adoptQuestions: (list) => adoptQuestions(list),
    isGroupConversation: (id) => isGroupConversation(id),
    queueAttentionRefresh: () => scheduler.queueAttentionRefresh(),
  });
  const {
    refreshGroups,
    answerGroupApproval,
    createGroup,
    updateGroupDetails,
    changeGroupGrant,
    changeGroupSubscription,
    changeGroupMember,
    leaveGroup,
    deleteGroup,
    archiveGroup,
  } = groups;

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
      computer: chatState.activeComputer,
      messages: [...chatState.messages],
      detachedMessageIds: [...chatState.detachedMessageIds],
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
      controlRequestPending: chatState.takeover !== null,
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

  // Registers one Subagent Run. Its title is the one its parent gave it, kept
  // for the background line and for an Approval card that names the source
  // before the Space's own approval read answers.
  // Takes a Conversation snapshot's background list for the page's own record:
  // every Run it names is a Subagent, and a Run the page held for that
  // Conversation which the snapshot no longer lists has ended.
  function seedPreview(id: string, preview: Chat["last_message_preview"]) {
    if (preview !== undefined) {
      const existing = chatState.previews[id];
      if (
        existing &&
        "at" in existing &&
        existing.at !== undefined &&
        compareTimestamps(existing.at, preview.at) > 0
      ) {
        return;
      }
      setPreview(setChatState, id, {
        text: preview.text,
        file: preview.file,
        card: preview.card,
        at: preview.at,
      });
    } else if (chatState.previews[id] === undefined) {
      setPreview(setChatState, id, null);
    }
  }

  function seedChats(chats: Chat[]) {
    for (const chat of chats) {
      seedBackground(chat.id, chat.background);
      seedPreview(chat.id, chat.last_message_preview);
    }
  }

  function seedGroups(groups: Group[]) {
    for (const group of groups) {
      seedBackground(group.id, group.background);
      seedPreview(group.id, group.last_message_preview);
    }
  }

  // Whether a Conversation's background line still names this Run. The line is
  // the page's last word that the Run is a Subagent: a Run whose start the page
  // missed is still recognized by its end or its card.
  // Keeps one Conversation's Subagent line current wherever the page holds it:
  // the roster's copy, the open Conversation, and the Group list read the same
  // projection, so a header and its roster row never disagree.
  // Whether one background state outranks another: a Run waiting for an answer
  // keeps the line while a newer turn queues behind it, and a working Run
  // outranks a queued one.
  // A Subagent Run changes a Conversation's read-only background line without a
  // roster read. It touches nothing else: no Chat state machine path sees this
  // Run, so a child's start, wait, or failure never moves the Chat's own
  // status, Stop, Activity card, or Composer.
  // A Subagent Run's card belongs to no Group activity row: the Conversation
  // shows it only in the background line.
  // Holds one Run in the Conversation's own projection. A Subagent Run never
  // enters it: the header, the roster badge, Stop, and the Composer read the
  // main lane alone.
  function noteThreads(messages: Message[]) {
    for (const message of messages) {
      const thread = message.thread_id ?? message.id;
      const isRoot = !message.thread_id || message.thread_id === message.id;
      registry.noteMessageThread(message.id, thread, message.chat);
      for (const run of [message.run, ...(message.runs ?? [])]) {
        if (run) {
          registry.setThread(run, thread, message.chat);
          if (isRoot) registry.noteRootRun(run);
        }
      }
    }
  }

  // Counts what the live maps still keep, for the test hook below.

  function forgetGroup(group: string) {
    threadCache.evictGroup(group);
    threadCache.evictThreadsByConversation(group);
    pendingUnknownUnread.delete(group);
    lastSentReadSeq.delete(group);
    const prefix = `${group}/`;
    for (const key of [...participatedThreads]) {
      if (key.startsWith(prefix)) participatedThreads.delete(key);
    }
    setParticipatedVersion((value) => value + 1);
    const runs = new Set([
      ...Object.keys(chatState.runs[group]?.active ?? {}),
      ...registry
        .entries()
        .filter(([, conversation]) => conversation === group)
        .map(([run]) => run),
    ]);
    clearGroupActivities(runs);
    retention.forgetChat(group);
    registry.forgetConversation(group);
    setChatState((draft) => {
      draft.groups = draft.groups.filter((known) => known.id !== group);
      delete draft.groupApprovals[group];
      delete draft.previews[group];
      delete draft.unread[group];
      delete draft.latestSeqs[group];
      delete draft.latestMainSeqs[group];
      delete draft.mainUnread[group];
      delete draft.mainUnreadSeq[group];
      delete draft.manualUnread[group];
      delete draft.mentionUnread[group];
      delete draft.relevantPreviews[group];
      delete draft.unreadThreads[group];
      delete draft.readSeqs[group];
      for (const key of Object.keys(draft.readSeqs)) {
        if (key.startsWith(prefix)) delete draft.readSeqs[key];
      }
      for (const key of Object.keys(draft.manualUnread)) {
        if (key.startsWith(prefix)) delete draft.manualUnread[key];
      }
      delete draft.runs[group];
      delete draft.drafts[group];
      delete draft.draftEdits[group];
      const removedQuestions = Object.entries(draft.questions)
        .filter(([, question]) => question.chat === group)
        .map(([id]) => id);
      for (const id of removedQuestions) delete draft.questionDrafts[id];
      for (const key of Object.keys(draft.threadDrafts)) {
        if (key.startsWith(`${group}/`)) delete draft.threadDrafts[key];
      }
      for (const key of Object.keys(draft.threadDraftEdits)) {
        if (key.startsWith(`${group}/`)) delete draft.threadDraftEdits[key];
      }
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
      registry.forgetRun(run);
      runRuntime.unsettle(run);
      forgetPlan(run);
    }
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
    const owner = registry.chatOf(run) ?? activeId();
    if (owner === null) return;
    if (isFollowing(run)) {
      resumeRun(run);
      return;
    }
    holdChatRun(owner, run, "running");
  }

  // The Chat list owns roster order and the availability mark. Publishing it
  // also updates the open Chat, whose Bot may have left the usable Bot list.
  function publishChatList(chats: Chat[]): Chat | undefined {
    const ordered = [...chats].sort((left, right) => compareBotIds(left.id, right.id));
    const readableChatIds = ordered.map((chat) => chat.id);
    conversationCache.evictMissing("chat", readableChatIds);
    threadCache.evictMissingThreads("chat", readableChatIds);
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
    const generation = epochs.run();
    try {
      const shown = await commands.command("bot_show", { bot: chat.bot });
      if (
        generation !== epochs.run() ||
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

  // An older Space has no attention_list. The previous client's two reads are
  // still the best answer it can give: approvals and credential requests stay
  // authoritative, while Questions and takeovers keep their event state.

  const groupEvents: GroupEventHost = {
    read: () => ({ groups: chatState.groups, activeGroup: chatState.activeGroup }),
    write: (groups, activeGroup) => updateChat({ groups, ...(activeGroup ? { activeGroup } : {}) }),
    refreshGroups: () => void refreshGroups({ coalesce: true }),
    forgetGroup,
    backToList,
    retireActiveChat: () => retireActiveChat(),
    accountId: () => account()?.id ?? null,
    taskChanged: () => setTaskEvents((count) => count + 1),
    boardChanged: () => setBoardEvents((count) => count + 1),
  };

  // The desktop shell has no Web Push. Its page reports the events the Space
  // would notify for, once the User has muted no scope and is not watching the
  // window; the shell draws the native notification. The payload names the Bot
  // and what happened, never work content.

  // A Run the page heard about ended: its Chat keeps whatever else holds it,
  // and the approvals it waited for no longer need attention.

  // Applies a decision the page heard about. Either answer lets the Run work
  // again: a deny rejects the waiting action alone, and the Run continues.
  // Answers one approval. The card waits for the Space and keeps the verdict.
  // Sends one Question answer. The Record's decision event updates the Card;
  // the page does not invent an answer while the command is in flight.
  // The Run Stop ends: the followed work, or the predecessor still working
  // while the page follows a newly queued Run.

  // Stops the target Run. The record ends it as cancelled; a stop is never an
  // approval answer, so it goes through its own command.

  // Reads the caller's Vault: the entries the Settings section lists and the
  // credential requests that still wait for the reader. A failed read answers
  // null, so the page keeps what its events told it.
  // Reads one Chat's credential request Cards, answered ones included, so a
  // verdict outlives the visit that gave it. A failed read answers null.
  // Every Question in one Conversation, including its recorded outcome. An old
  // Space has no such read, so its live Question events remain the only source.
  // Takes the Space's word about the Vault: the entries, and the credential
  // requests that still wait. The read says nothing about a request this page
  // already watched being answered, so that one stays away; the Cards of the
  // Chat on screen are read on their own, with their answers.
  // A newer whole-Vault read may add or reaffirm a request while an older
  // calibration is still on its way. The revision lets that calibration prune
  // only the requests that have not changed since its own read began.
  // Reads the Vault again after the record says an entry or a request changed.
  // Event-driven reads publish the same status as Settings' explicit read, so
  // a superseded Settings answer leaves the newer event's status untouched.
  // Applies an answer this page sent or heard about: the Card keeps the verdict,
  // the request stops waiting, and the Run it held either works again or ends.
  // Answers one credential request with the values the User typed. A secret
  // leaves with the command and is never kept on this page.
  // Answers one credential request with a saved entry the User chose. A
  // persistent grant also lets the Bot use that entry from now on.
  // Declines one credential request; the Run resumes with the refusal.
  // Answers every card that still waits, one answer after another: the page
  // sends one decision at a time, and each card takes its own outcome.
  // Applies the state a takeover answer leaves. The answer may have been
  // stale, so the page reads the wait the Space returns instead of applying
  // the button the User pressed.
  // Answers one takeover request. The answer names the request it answers, so
  // a delayed press cannot answer a later Card. Take control also opens the
  // Bot's screen and claims it once its picture is live, so the User can start
  // on it; the Run resumes when the screen is given back.
  // The Chat page knows whether this desktop is the Computer itself. When
  // that identity or the daemon's grant changes, cancel an acceptance that can
  // no longer reach the Screen instead of leaving its Run waiting.
  // Reads the place of the Run this page follows, once, from the record.

  // Opens a view from the roster or a library's own Back. On a phone a surface
  // the shell selects is a step of its own, so the history gets an entry for
  // it: the system Back then leaves the library for the surface before it
  // rather than skipping it.

  // Opens the Chat a Bot names. A Bot's Chat exists for as long as the Bot
  // does, so a Chat this page has not read yet still opens by the identifier
  // the Bot carries: the reads answer with the record's own projection. A Chat
  // the Space refuses shows its refusal in the Chat's place.

  // What a send left behind, so the composer knows whether to take its Message
  // back. A refusal, an upload that failed, and a reader who moved on before the
  // Message left are all definite: nothing was sent. A lost acknowledgement is
  // not, so the draft stays where the User left it.
  // Whether a command's acknowledgement was lost rather than answered. The
  // transport states whether it knows the outcome: a command that never left the
  // client or that the Space refused is certain, while a command that was sent
  // and never answered may have been recorded all the same.
  // Uploads one File, or shows why that failed and resolves null.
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

  // Re-reads the workspace lists without disturbing an open Chat: the reader
  // stays in the mounted Conversation, and the Bot it shows is refreshed from
  // the list so a Model bound by this or another client is picked up in place.
  // Select the Primary Bot's Chat only when no Conversation was open yet.
  async function recheckWorkspace(): Promise<void> {
    const alreadyOpen = chatState.activeChat !== null || chatState.activeGroup !== null;
    await record().loadWorkspace(!alreadyOpen && !isMobile());
    const currentBot = chatState.activeBot;
    if (currentBot !== null) {
      const updated = chatState.bots.find((known) => known.id === currentBot.id);
      if (updated) updateChat({ activeBot: updated });
    }
  }

  // After a Provider write, refresh the workspace lists the same way.
  async function refreshWorkspaceAfterProviderWrite(): Promise<void> {
    await recheckWorkspace();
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
    } finally {
      setVendorsLoaded(true);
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

  // The screen the User is on, as one history entry.

  // Reads the Bot and Chat lists again, so a rename, move, or sharing change
  // shows in the roster and in the Chat already open.

  // Edit is a Chat request, never a form in the panel. The draft names the
  // Automation by its display name so the Bot can find it without an id.
  async function editAutomation(work: AutomationView, field: "schedule" | "prompt"): Promise<void> {
    const bot = chatState.pageBot;
    if (!bot) return;
    const text = t(
      field === "prompt" ? "bot.automation.edit.prompt" : "bot.automation.edit.schedule",
      {
        name: work.name,
      },
    );
    await openBotChat(bot, {
      leaveSettingsTo: (chat) => {
        setDraft(setChatState, chat.id, text, true);
        persistDraft(account()?.id ?? null, "draft", chat.id, text);
      },
    });
    queueMicrotask(() =>
      document
        .querySelector<HTMLTextAreaElement>(".chat-pane:not(.chat-pane--retiring) .composer__input")
        ?.focus(),
    );
  }

  // Opens one Bot's page through main's Bot page boundary. Automation is a
  // separate tab with its own read generation, so each opening starts it empty
  // and rejects answers from the Bot page the User left.
  async function selectPageBot(bot: Bot) {
    automation.reset();
    await botPage.selectPageBot(bot);
  }

  function renameBot(name: string) {
    return botPage.updateBot({ name });
  }

  async function saveBotPicture(picture: BotPicture): Promise<boolean> {
    return botPage.updateBot({ picture }, { surfaceError: false });
  }

  async function setResponseMode(mode: ResponseMode): Promise<boolean> {
    return botPage.updateBot({ response_mode: mode });
  }

  // Sends only what changed: a Bot without its own Model or level follows the
  // Space's default, and an absent field leaves the Bot's own choice alone.
  // Going back to the default is a field of its own, because an absent Model or
  // level leaves the choice alone.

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

  // Reads the Computers this Space can use, which the Settings surface lists and
  // a Bot page moves between. The open Chat and Bot page keep their own view,
  // so replace those snapshots when the refreshed list contains them.

  // A BotShow answer is the authorized path for a Computer another User owns,
  // which the personal Computers list never carries.

  // Refreshes the Settings list and every open Computer snapshot. Owned views
  // come from ComputerList; a Computer another User owns is absent from that
  // list, so its open Chat uses the authorized BotShow path. An open Bot page
  // always reloads through BotShow, which also retires any older page read.

  // Whether the Chat on screen shows an SSH Computer, whose status only the
  // Computer list carries.

  // A resumed snapshot may have missed ephemeral Computer notices while the
  // browser was offline. Reread until no newer notice arrived during the read.

  // Ephemeral capability and permission notices carry no record event. Refresh
  // only when the notice names a Computer this page currently shows.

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
    computerUpdates,
    digestWaiting,
    digestWaitingUnknown,
    digestWaitingMemberKeys,
    digestWaitingPreviews,
    groupProgress,
    groupStates,
    queuedCancelTarget,
    shellWorkJobline,
    shownActivities,
    shownActivity,
    waitingBots,
    waitingRequests,
    waitingRequestsAuthoritative,
    waitingOf,
    waitingRunOf,
  } = createChatSelectors({
    account,
    connectionUncertain,
    activeConversation,
    activeId,
    activity,
    chatState,
    followed: () => runRuntime.followed(),
    groupActivities,
    isSubagentRun,
    plans,
    runChatOf: (run) => registry.chatOf(run),
    runBotOf: (run) => registry.botOf(run) ?? null,
    runThreadOf: (run) => registry.threadOf(run),
    isRootRun: (run) => registry.isRootRun(run),
    workingPredecessor,
    muted: notifications.muteState,
    muteCurrent: notifications.muteIsCurrent,
    muteFact: notifications.muteFact,
    muteAtProjection: notifications.muteStateAtProjection,
    boards: () => deps.boards?.() ?? [],
  });

  // An empty Work jobline with no Activity card and no waiting card is only a
  // placeholder. If it sits online that way for a few seconds, verify the Chat
  // once with `bot_show`; when the Space still names an active Run, read it so
  // the real Activity card can appear. The same Chat and Run set is checked at
  // most once, and no timer repeats after it fires.
  let shellWorkTimer: number | null = null;
  let pendingShellWorkKey: string | null = null;
  const checkedShellWork = new Set<string>();

  function clearShellWorkTimer(): void {
    if (shellWorkTimer !== null) {
      window.clearTimeout(shellWorkTimer);
      shellWorkTimer = null;
    }
    pendingShellWorkKey = null;
  }

  async function verifyShellWork(chat: Chat, generation: number, session: number) {
    if (connectionUncertain()) return;
    if (chat.bot_usable === false) return;
    const knownBeforeRead = new Set(Object.keys(chatState.runs[chat.id]?.active ?? {}));
    if (knownBeforeRead.size === 0) return;
    try {
      const shown = await commands.command("bot_show", { bot: chat.bot });
      if (epochs.session() !== session || epochs.run() !== generation) return;
      if (chatState.activeChat?.id !== chat.id || chatState.activeGroup !== null) return;
      if (connectionUncertain()) return;
      const fresh = shown.chat;
      const current = chatState.activeChat;
      if (!fresh || fresh.id !== chat.id || !current) return;
      const nextChat = { ...current, ...fresh } as Chat;
      const listed = chatState.chats.find((known) => known.id === fresh.id);
      updateChat({
        activeChat: nextChat,
        ...(listed
          ? {
              chats: chatState.chats.map((known) =>
                known.id === fresh.id ? ({ ...known, ...fresh } as Chat) : known,
              ),
            }
          : {}),
      });
      const activeRun = fresh.active_run;
      const authoritative = activeRun && !runRuntime.isSettled(activeRun) ? [activeRun] : [];
      const retired = reconcileChatRuns(
        setChatState,
        fresh.id,
        authoritative,
        knownBeforeRead,
        fresh.status,
        { preserveSiblings: true },
      );
      if (retired.length > 0) {
        clearGroupActivities(retired);
        const followed = runRuntime.followed()?.run ?? null;
        if (followed !== null && retired.includes(followed)) clearFollowed();
      }
      const run = authoritative[0];
      if (run === undefined) return;
      const read = runRuntime.readRun(`${generation}:shell:${run}`, run, "reconcile");
      if (!read) return;
      try {
        const view = await read.promise;
        if (epochs.session() !== session || epochs.run() !== generation) return;
        if (chatState.activeChat?.id !== chat.id || chatState.activeGroup !== null) return;
        if (runRuntime.isSettled(run)) return;
        const currentFollowed = runRuntime.followed();
        if (currentFollowed !== null && currentFollowed.run !== run) return;
        runRuntime.applyRunView(view, read.planRead, read.previewRevision);
        if (
          !view.quiet &&
          !view.subagent &&
          !isBackgroundRun(view.id) &&
          !isUnfinished(view.status)
        ) {
          await refreshActive(nextChat, generation);
        }
      } catch {
        // The Run may have ended; a later lifecycle read settles the Chat.
      }
    } catch {
      // A failed check leaves the projection for the next lifecycle event.
    }
  }

  createEffect(
    () => {
      const shell = shellWorkJobline();
      const conversation = activeConversation();
      const singleChat = shell && conversation !== null && !isGroup(conversation);
      const activeRuns = singleChat
        ? Object.keys(chatState.runs[conversation.id]?.active ?? {})
            .filter((run) => !isSubagentRun(run))
            .sort()
        : [];
      return {
        chat: singleChat ? (conversation as Chat) : null,
        key:
          singleChat && activeRuns.length > 0
            ? `${conversation.id}\u0000${activeRuns.join(",")}`
            : null,
      };
    },
    ({ chat, key }) => {
      if (chat === null || key === null || checkedShellWork.has(key)) {
        clearShellWorkTimer();
        return;
      }
      if (pendingShellWorkKey === key) return;
      clearShellWorkTimer();
      pendingShellWorkKey = key;
      const generation = epochs.run();
      const session = epochs.session();
      shellWorkTimer = window.setTimeout(() => {
        shellWorkTimer = null;
        pendingShellWorkKey = null;
        if (checkedShellWork.has(key)) return;
        if (epochs.session() !== session || epochs.run() !== generation) return;
        if (chatState.activeChat?.id !== chat.id || chatState.activeGroup !== null) return;
        checkedShellWork.add(key);
        void verifyShellWork(chat, generation, session);
      }, SHELL_WORK_CHECK_DELAY_MS);
    },
  );

  const digestRetryable = createMemo(() => {
    const acc = account();
    if (acc === null) return 0;
    return projectAttentionGroups({
      entries: attentionEntries(),
      summons: chatState.attentionSummons,
      taskRequests: chatState.attentionTaskRequests,
      outcomes: chatState.recentOutcomes,
      boards: deps.boards?.() ?? [],
      groups: chatState.groups,
      account: acc,
    }).retryable.length;
  });

  // The verifiable members of the current projection: waiting request keys
  // (including unconfirmed candidates) plus outcome task:seq identities. A
  // deferred trigger and a shown batch record these so a complete calibration
  // can tell the same members apart from a fully replaced batch.
  const digestBatchMembers = (): string[] => [
    ...digestWaitingMemberKeys(),
    ...chatState.recentOutcomes.map((outcome) => `outcome:${outcome.task}:${outcome.seq}`),
  ];
  // The projection key a background refresh describes. A second refresh with
  // the same key is a duplicate of the read already in flight; a different
  // key means the projection changed while that read was on the wire.
  const digestBackgroundRefreshKey = (): string => {
    const waiting = digestWaiting();
    const unknown = digestWaitingUnknown();
    const outcomes = chatState.recentOutcomes;
    return [
      `wait:${waiting}`,
      `backlog:${waiting + outcomes.length}`,
      `retry:${digestRetryable()}`,
      `unknown:${unknown}`,
      attentionEntries().map(attentionId).join(","),
      outcomes.map((outcome) => `${outcome.task}:${outcome.seq}`).join(","),
      chatState.attentionSummons.map((summon) => `summon:${summon.summon}`).join(","),
      chatState.attentionTaskRequests.map((request) => `task:${request.task}`).join(","),
      chatState.attentionItems
        .map(
          (item) =>
            `${item.id}:${item.kind}:${item.conversation}:${item.created_at}:${
              item.expires_at ?? ""
            }:${item.summary}`,
        )
        .join(","),
      chatState.computerUpdates.map((notice) => `${notice.computer_id}:${notice.status}`).join(","),
    ].join("|");
  };
  const digestContentKey = (): string => {
    return [
      attentionEntries().map(attentionId).join(","),
      chatState.recentOutcomes.map((outcome) => `${outcome.task}:${outcome.seq}`).join(","),
      chatState.attentionSummons.map((summon) => `summon:${summon.summon}`).join(","),
      chatState.attentionTaskRequests.map((request) => `task:${request.task}`).join(","),
      chatState.attentionItems
        .map(
          (item) =>
            `${item.id}:${item.kind}:${item.conversation}:${item.created_at}:${
              item.expires_at ?? ""
            }:${item.summary}`,
        )
        .join(","),
      chatState.computerUpdates.map((notice) => `${notice.computer_id}:${notice.status}`).join(","),
    ].join("|");
  };
  digestRuntime = createDigestRuntime({
    commands,
    chat: chatState,
    updateChat,
    accountId: () => account()?.id ?? null,
    waitingCount: () => digestWaiting(),
    retryableCount: () => digestRetryable(),
    unknownWaitingCount: () => digestWaitingUnknown(),
    batchMembers: digestBatchMembers,
    backgroundRefreshKey: digestBackgroundRefreshKey,
    contentKey: digestContentKey,
    attentionGeneration: () => chatState.attentionGeneration,
    activeConversation,
    refreshAttention: () => scheduler.queueAttentionRefresh(),
  });
  // The view reports the card it actually mounted in the ready main Chat
  // stream. A report for a withdrawn or replaced batch is ignored.
  function digestReportShown(fingerprint: string): void {
    const current = chatState.digest;
    if (current === null || current.fingerprint !== fingerprint || !chatState.attentionLoaded) {
      return;
    }
    setDigestShownFingerprint(fingerprint);
  }
  // One card refreshes in place when the backlog it describes moves; an open
  // card keeps only its last actionable waiting request or retryable failure
  // below two, and leaves the view once only non-actionable results remain.
  // The composition signature covers the unmuted waiting count, backlog,
  // retryable eligibility, keep-last eligibility, and raw attention item
  // identity so a count-only change or a permission/mute shift is never
  // swallowed, while keeping an answer whose counts mismatch the page from
  // looping a refresh on every answer.
  createEffect(
    () => {
      const loaded = chatState.attentionLoaded;
      // Track the projection generation so a return waiting for a fresh
      // projection is re-evaluated as soon as calibration lands.
      const attentionGeneration = chatState.attentionGeneration;
      const waiting = digestWaiting();
      const unknown = digestWaitingUnknown();
      const outcomes = chatState.recentOutcomes;
      const current = chatState.digest;
      if (current === null || !loaded) {
        return null;
      }
      const entries = attentionEntries();
      const retryable = digestRetryable();
      const backlog = waiting + outcomes.length;
      const batchMembers = digestBatchMembers();
      const replaced = digestBatchReplaced(current.members, batchMembers);
      const keep = waiting > 0 || retryable > 0;
      const uncertain = digestRuntime?.isUncertain() ?? false;
      return {
        current,
        fingerprint: current.fingerprint,
        backlog,
        devices: chatState.computerUpdates.map((notice) => ({ ...notice })),
        currentDevices: (current.computerUpdates ?? []).map((notice) => ({ ...notice })),
        shown: current.waiting + current.unreadOutcomes,
        keepLast: keep && !replaced,
        replaced,
        unresolved: unknown > 0,
        shownFingerprint: digestShownFingerprint(),
        uncertain,
        generation: attentionGeneration,
        signature: [
          `wait:${waiting}`,
          `backlog:${backlog}`,
          `retry:${retryable}`,
          `keep:${keep ? 1 : 0}`,
          `unknown:${unknown}`,
          `replaced:${replaced ? 1 : 0}`,
          entries.map(attentionId).join(","),
          outcomes.map((outcome) => `${outcome.task}:${outcome.seq}`).join(","),
          chatState.attentionSummons.map((summon) => `summon:${summon.summon}`).join(","),
          chatState.attentionTaskRequests.map((request) => `task:${request.task}`).join(","),
          chatState.attentionItems
            .map(
              (item) =>
                `${item.id}:${item.kind}:${item.conversation}:${item.created_at}:${
                  item.expires_at ?? ""
                }:${item.summary}`,
            )
            .join(","),
          chatState.computerUpdates
            .map((notice) => `${notice.computer_id}:${notice.status}`)
            .join(","),
        ].join("|"),
      };
    },
    (value) => {
      // Consume parked qualifications only in the effect's side-effect phase:
      // the tracking computation above must stay read-only so a keep-last title
      // update never writes into an owned reactive scope.
      if (value === null) {
        digestRuntime?.recheckQualification();
        digestSignature = "";
        setDigestShownFingerprint(null);
        return;
      }
      if (!value.replaced) digestRuntime?.recheckQualification();
      const shown = value.shownFingerprint;
      if (shown !== null && shown !== value.fingerprint) {
        setDigestShownFingerprint(null);
      }
      const wasShown = shown === value.fingerprint;
      const first = digestSignature === "";
      if (value.replaced) {
        digestSignature = value.signature;
        // While candidates are still unconfirmed the original members are only
        // temporarily unverifiable: keep the batch parked. Once the
        // calibration completes with every original member gone, the old
        // qualification and any in-flight response are revoked; an ordinary
        // background replacement never becomes a new trigger by itself.
        if (value.unresolved) return;
        setDigestShownFingerprint(null);
        // Retire the old card and its own reads first, then let the runtime
        // dispatch any away trigger that was waiting for this new projection.
        digestRuntime?.retireCard();
        updateChat({ digest: null });
        queueMicrotask(() => {
          digestRuntime?.recheckQualification();
        });
        return;
      }
      if (
        !digestCardShouldShow({
          backlog: value.backlog,
          shown: wasShown,
          keepLast: value.keepLast,
        })
      ) {
        digestSignature = value.signature;
        // Unconfirmed candidates may still restore the threshold or the last
        // actionable item: keep the unrevoked batch parked instead of retiring
        // it and losing the legitimate trigger.
        if (value.uncertain) return;
        setDigestShownFingerprint(null);
        digestRuntime?.retire();
        updateChat({ digest: null });
        queueMicrotask(() => {
          digestRuntime?.recheckQualification();
        });
        return;
      }
      if (value.backlog < 2) {
        digestSignature = value.signature;
        digestRuntime?.syncKeepLastDevices(value.devices);
        digestRuntime?.confirmKeepLast();
        return;
      }
      if (!first && value.signature === digestSignature) {
        return;
      }
      digestSignature = value.signature;
      // A freshly opened card already describes the snapshot its own counts
      // came from; only a disagreement with the page asks for a re-read.
      if (first && value.backlog === value.shown) return;
      // Run after this effect so the refresh reads the store outside the
      // tracking scope the diagnostics guard.
      queueMicrotask(() => {
        void digestRuntime?.refresh("refresh");
      });
    },
  );

  // The shell's handles on the runtime: a sign-out resets what the page follows,
  // a Bot page closes its read generation, and the app's cleanup stops the
  // timers the runtime owns.
  function resetSession(): void {
    record().resetSession();
    clearShellWorkTimer();
    checkedShellWork.clear();
    clearStoredDrafts();
    clearQuotaDismissals();
    pendingUnknownUnread.clear();
    scheduler.clearAttentionRefresh();
    scheduler.reset();
    runUsage.reset();
    setDesktopRefusals({});
    groups.reset();
    bots.reset();
    computers.reset();
    setProviderWriting(false);
    notifications.reset();
    clearReadStateRefresh();
    readStateVersion += 1;
    readStateLoaded = false;
    inFlightReadState = null;
    participatedThreads.clear();
    participatedThreadsComplete = false;
    setParticipatedVersion((value) => value + 1);
    lastSentReadSeq.clear();
    setActiveThreadIdSignal(null);
    groupStreamVisible = true;
    setOpenReadSeq(null);
    presence.stop();
    digestRuntime?.retire();
    digestRuntime?.stop();
    digestSignature = "";
    setDigestShownFingerprint(null);
    updateChat({
      digest: null,
      recentOutcomes: [],
      computerUpdates: [],
      attentionLocalHandled: {},
      latestSeqs: {},
      latestMainSeqs: {},
      mainUnreadSeq: {},
      ...conversationLoadPatch("idle", false),
      conversationRefreshFailed: false,
      conversationRefreshRetrying: false,
      conversationAuxDegraded: false,
      conversationAuxSettled: false,
      drafts: {},
      draftEdits: {},
      draftQuotes: {},
      threadDrafts: {},
      threadDraftEdits: {},
    });
    conversationCache.reset();
    threadCache.reset();
    clearComposerFocus();
    setMutesLoaded(false);
    invalidateBotReads();
    epochs.bumpSession();
    epochs.bumpRun();
    vault.reset();
    takeover.reset();
    runRuntime.resetSession();
    workStop.reset();
    reset();
    vendorsRead = false;
    setVendors([]);
    setVendorsLoaded(false);
  }

  function markWaitingHandled(key: string, context?: AttentionLocalHandled): void {
    const entry =
      context ??
      (() => {
        const identities = attentionMemberIdentities({
          entries: attentionEntries(),
          summons: chatState.attentionSummons,
          taskRequests: chatState.attentionTaskRequests,
          attentionItems: chatState.attentionItems,
        });
        return {
          generation: chatState.attentionGeneration,
          identity: identities.get(key) ?? key,
          members: [...identities.keys()],
        };
      })();
    setChatState((draft) => {
      draft.attentionLocalHandled = {
        ...draft.attentionLocalHandled,
        [key]: entry,
      };
    });
  }

  function invalidateBotReads(): void {
    botPage.invalidateBotReads();
    automation.invalidate();
  }

  // Applies the fields a live SpaceUpdated event named. The Chat keeps these
  // beside the Space's own policy read so a toggle reaches an open Chat
  // without waiting for a default Model change or a reload.
  function updateSpacePolicy(patch: Partial<SpacePolicyState>): void {
    setChatState((draft) => {
      Object.assign(draft.spacePolicy, patch);
    });
  }

  function closeBotPage(): void {
    botPage.closeBotPage();
    automation.reset();
  }

  function dispose(): void {
    if (typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", onVisibilityChange);
    }
    clearReadStateRefresh();
    presence.stop();
    digestRuntime?.dispose();
    groups.reset();
    bots.reset();
    vault.reset();
    runRuntime.dispose();
    removeConnectionListener?.();
    removePreviewReconnectListener?.();
    clearShellWorkTimer();
    checkedShellWork.clear();
    connection.dispose();
    commands.onComputerChanged = null;
    commands.onWindowPreviewsChanged = null;
    computers.dispose();
    scheduler.dispose();
    paneHandoff.dispose();
    conversationCache.reset();
    threadCache.reset();
  }

  const recordHost: RecordHost = {
    commands,
    epochs,
    chat: chatState,
    setChatState,
    updateChat,
    updateShell,
    updateSettings,
    updateSpacePolicy,
    accountId: () => account()?.id ?? null,
    activeId,
    activeThreadId,
    pageBotId,
    view,
    settingsOpen,
    searchOpen,
    isMobile,
    readsConversation,
    isGroupStreamVisible: () => groupStreamVisible,
    isSoloOwnerContainer: (conversation) => {
      const acting = account()?.id ?? "";
      if (acting === "") return false;
      const known = deps.isSoloOwnerContainer?.(conversation, acting);
      if (known !== undefined) return known;
      const group =
        chatState.activeGroup?.id === conversation
          ? chatState.activeGroup
          : chatState.groups.find((entry) => entry.id === conversation);
      return group !== undefined && isSoloOwnerContainer(group, acting);
    },
    isBoardConversation,
    isGroupConversation,
    botOfChat,
    record,
    groupEvents,
    notifications,
    registry,
    retention,
    cache: conversationCache,
    threadCache,
    noteComputerChanged: () => {
      computerChangeGeneration += 1;
    },
    run: runRuntime,
    runUsage,
    scheduler,
    takeover,
    vault,
    attention,
    background,
    groups,
    computers,
    bots,
    botPage,
    automation,
    activity: runActivity,
    desktop,
    noteDesktopRefusal,
    forgetGroup: (group) => forgetGroup(group),
    rememberAnswerable,
    forgetAnswerable,
    rememberPendingUnknownUnread,
    onLiveMessageRead: (conversation, seq) => markConversationRead(conversation, seq),
    participatesInThread,
    noteParticipatedThread,
    hasCompleteParticipatedThreads: () => participatedThreadsComplete && readStateLoaded,
    scheduleReadStateRefresh,
    resumeScreenWait,
    setPageEvents,
    setBoardEvents,
    setLibraryEvents,
    setPeopleEvents,
    setComputerEvents,
    setFileEvents,
    setBoardContentEvents,
    setProviderEvents,
    setVaultEvents,
    setTaskEvents,
    setRunEvents,
    setRuleEvents,
    refreshApprovalPreferences,
    refreshFeatureFlags,
  };
  function handleRecordEvent(event: RecordEvent, options?: { historical?: boolean }) {
    foldRecordEvent(recordHost, event, options);
  }

  // The port the app model's record feed consumes: this page's event fold and
  // the reads calibration and the workspace load publish through. The shell
  // creates the feed with this object after this runtime exists.
  const recordHooks = {
    commands,
    updateShell,
    updateChat,
    applyRecordEvent: (event: RecordEvent, options?: { historical?: boolean }) =>
      handleRecordEvent(event, options),
    applyMutedEvent: (event: RecordEvent) => notifications.applyEvent(event, { historical: true }),
    calibrate,
    snapshotActiveRuns: () => snapshotActiveRuns(chatState.runs),
    reconcileRunsFromLists,
    hasActiveRuns: () => hasActiveRuns(chatState.runs),
    connectionUncertain,
    refreshAfterResume,
    markAllGapped: () => {
      conversationCache.markAllGapped();
      threadCache.markAllGapped();
    },
    loadMutes: () => notifications.loadMutes(),
    invalidateMutes: () => notifications.invalidate(),
    loadReadState,
    startPresence: () => {
      presence.start();
      digestRuntime?.start();
    },
    setAutomationsSupported: (supported: boolean) => {
      setChatState((draft) => {
        draft.standing.supported = supported;
      });
    },
    markMutesLoaded: () => {
      setMutesLoaded(true);
    },
    orderBots,
    seedChats,
    seedGroups,
    activeConversation,
    activeId,
    conversationLoadState: () => chatState.conversationLoadState,
    conversationAuxDegraded: () => chatState.conversationAuxDegraded,
    conversationRefreshFailed: () => chatState.conversationRefreshFailed,
    conversationGeneration: () => epochs.run(),
    isMobile,
    remember,
    selectConversation,
    retryConversationRefresh,
  };

  return {
    activity,
    addRule: botPage.addRule,
    allowAllApprovals,
    // The page falls back to its older role-based Question reads when the Space
    // predates attention_list.
    attentionUnsupported: () => scheduler.attentionUnsupported(),
    refreshAttention: () => scheduler.queueAttentionRefresh(),
    attentionEntries,
    computerUpdates,
    digestWaiting,
    digestWaitingUnknown,
    digestBatchMembers,
    digestWaitingPreviews,
    digestShownFingerprint,
    digestReportShown,
    digestAck: () => digestRuntime?.ack() ?? Promise.resolve(),
    digestDismiss: () => digestRuntime?.dismiss(),
    digestRefresh: (trigger: DigestTrigger | "refresh" = "refresh") =>
      digestRuntime?.refresh(trigger) ?? Promise.resolve(),
    digestToggleCollapsed: () => digestRuntime?.toggleCollapsed(),
    backToList,
    busyChat,
    canStop,
    chatProgress,
    chatStates,
    chatStatus,
    closeBotPage,
    connection,
    connectionUncertain,
    closeChat,
    connectVendor,
    connectProvider,
    createBot,
    importBotTemplate,
    openImportedBot,
    deleteBot,
    createGroup,
    updateGroupDetails,
    changeGroupGrant,
    changeGroupSubscription,
    changeGroupMember,
    deleteGroup,
    archiveGroup,
    decideApproval,
    decideQuestion,
    decideControlRequest,
    cancelControlRequest,
    declineCredential,
    dispose,
    dropGrant,
    dropReadGrant,
    editAutomation,
    beginInitialOpen,
    finishChatRetire: paneHandoff.finishChatRetire,
    finishInitialOpen,
    focus,
    focusMessage,
    composerFocus,
    clearComposerFocus,
    consumeComposerFocus,
    grantFolder,
    grantCredential,
    grantReadFolder,
    groupProgress,
    groupStates,
    handleRecordEvent: (event: RecordEvent) => record().handleRecordEvent(event),
    invalidateBotReads,
    loadVendors,
    providerWriting,
    recordHooks,
    threadCache,
    conversationCache,
    setWorkspaceReadyHandler: (handler: () => Promise<void>) =>
      record().setWorkspaceReadyHandler(handler),
    shouldRestoreScreen: () => record().shouldRestoreScreen(),
    leavingChat: paneHandoff.leavingChat,
    loadWorkspace: (selectTarget?: boolean) => record().loadWorkspace(selectTarget),
    recheckWorkspace,
    loadAutomationHistory: automation.loadHistory,
    loadAutomations: automation.load,
    previewAutomation: automation.preview,
    loadMutes: notifications.loadMutes,
    loadReadState,
    activeThreadId,
    setActiveThreadId,
    onGroupStreamVisibleChange: setGroupStreamVisible,
    noteGroupThreadsLoaded,
    participatedThreadIds,
    openReadSeq,
    hasDirectUnread,
    markConversationRead,
    markConversationAllRead,
    markThreadRead,
    setManualUnread,
    markAllThreadsRead,
    moveBotTo: botPage.moveBotTo,
    setBotTools: botPage.setBotTools,
    notificationBusy: notifications.busy,
    notificationMuted: notifications.muted,
    notificationMuteState: notifications.muteState,
    notificationMuteCurrent: notifications.muteIsCurrent,
    mutesLoaded,
    setNotificationMuted: async (scope: NotificationScope, value: boolean) => {
      const saved = await notifications.setMuted(scope, value);
      // A refused write rolls back to the trusted fact and then re-reads the
      // table and attention projection so a concurrent list answer that was
      // skipped for this write is confirmed instead of leaving a stale mute
      // as an unmuted admission.
      if (!saved) void notifications.loadMutes();
      scheduler.queueAttentionRefresh();
      return saved;
    },
    noteThreads,
    runThreadOf: registry.threadOf,
    runOriginOf: registry.originOf,
    isSubagentRun,
    openBotChat,
    openControlRequest,
    openBotPanel,
    pageBotId,
    pageEvents,
    runEvents,
    vaultEvents,
    fileEvents,
    panes: paneHandoff.panes,
    botsGeneration,
    refreshBots,
    refreshGroups,
    refreshComputers,
    refreshConversation,
    retryConversation,
    reloadAfterReconnect,
    retryConversationRefresh,
    refreshVault,
    saveMemory: botPage.saveMemory,
    removeMemory: botPage.removeMemory,
    removeRules: botPage.removeRules,
    removeAutomation: automation.remove,
    renameBot,
    saveBotDescription,
    saveBotInstructions,
    saveBotPicture,
    resetSession,
    resetWorkspace,
    saveBotModel,
    saveCredential,
    runAutomation: automation.run,
    screenOpen,
    screenState,
    reportScreenState,
    clearScreenState,
    selectChat,
    selectGroup,
    loadEarlierMessages,
    readQuoteSource,
    selectPageBot,
    sendMessage,
    leaveGroup,
    setFocus,
    setFocusMessage,
    setFullAccess,
    setPageBotId: botPage.setPageBotId,
    setResponseMode,
    setAutomationsPaused: automation.setPaused,
    setScreenOpen,
    setControlRequestClaim,
    subagentShow: (subagent: string) => readSubagent(commands, subagent),
    subagentStop: (subagent: string) => stopSubagent(commands, subagent),
    subagentList: (chat: string) => listSubagents(commands, chat),
    shownActivity,
    shownActivities,
    desktopRefusals,
    startFollowing: () => record().startFollowing(),
    stopRun,
    cancelQueuedRun,
    queuedCancelTarget,
    workStop: {
      stopping: workStop.stopping,
      error: workStop.error,
      stop: workStop.stop,
      retry: workStop.retry,
      reset: workStop.reset,
    },
    stoppedActivity,
    threadStopped,
    retireThreadStoppedForBot,
    controlRequestClaim,
    controlRequestIntent,
    clearControlRequestIntent,
    updateBotAccess: botPage.updateBotAccess,
    vendors,
    vendorsLoaded,
    waitingBots,
    waitingRequests,
    markWaitingHandled,
    waitingRequestsAuthoritative,
    waitingOf,
    waitingRunOf,
  };
}

// What one Chat page reads and writes: the shell hands this runtime to the page
// surface, and the surface exposes it in page terms.
export type ChatRuntime = ReturnType<typeof createChatRuntime>;
