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
  Conversation,
  FileSummary,
  Group,
  GroupApproval,
  Message,
  QuestionView,
  VaultList,
} from "@/shared/api";
import { isGroup } from "@/shared/api";
import { isAudienceApproval, mergeApprovals, mergeGroupApprovals } from "@/shared/lib/chat";
import { compareSeq } from "@/shared/lib/primitives";
import { prependEarlierMessages, unpackMessagePage } from "./messages";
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
  isSubagentRun(run: string | null | undefined): boolean;
  noteRun(run: string, chat: string, bot?: string | null): void;
  holdChatRun(chat: string, run: string, step: RunStep): void;
  restoreRun(chat: Conversation, messages: Message[], generation: number): Promise<boolean>;
  refreshActive(chat: Conversation, generation: number): Promise<void>;
  settleCurrentRun(generation: number): Promise<void>;
  computerChangeGeneration(): number;
  refreshComputers(): Promise<void>;
  isBoardConversation(conversation: string): boolean;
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

  async function selectConversation(
    conversation: Conversation,
    focus?: string | null,
    message?: string | null,
    thread?: string | null,
  ) {
    // Re-selecting the Conversation already ready on screen is a no-op: it
    // must not clear the stream, flash loading, or repeat its reads.
    const current = deps.activeConversation();
    if (
      current?.id === conversation.id &&
      deps.chat.conversationLoadState === "ready" &&
      !focus &&
      !message &&
      !thread
    ) {
      // Still acknowledge a reply that arrived while the Chat was behind
      // another surface: no re-read, but the row is read again.
      if (!isGroup(conversation) && isTabVisible()) {
        deps.captureOpenReadSeq?.(conversation.id);
        deps.noteConversationRead(conversation.id);
        if (deps.markConversationRead) {
          deps.markConversationRead(conversation.id);
        } else {
          deps.setChatState((draft) => {
            draft.unread[conversation.id] = false;
          });
        }
      }
      return;
    }
    let generation = -1;
    let outcome: "ready" | "failed" | null = null;
    let committed = false;
    try {
      // The generation changes first, so even a throw in the synchronous reset
      // below belongs to this selection and still settles its load state.
      deps.epochs.bumpRun();
      generation = deps.epochs.run();
      // The Chat on screen keeps its view (and its apps' frames) until they close.
      deps.resetGroupStreamVisible?.();
      deps.handOffChat(conversation.id);
      deps.epochs.bumpNavigation();
      const computerGeneration = deps.computerChangeGeneration();
      deps.dropFollowed();
      deps.clearActivities();
      deps.clearUsage();
      // The reader left the Chat that was open: no read of it is on its way, so
      // what the page kept live for it retires before the new Chat's read lands.
      if (deps.chat.activeChat) deps.forgetChat(deps.chat.activeChat.id);
      const group = isGroup(conversation) ? conversation : null;
      const chat = isGroup(conversation) ? null : conversation;
      // Prefill the Bot and its known Computer from the workspace lists so the
      // header and composer are usable while the first read is still in flight.
      const knownBot = chat
        ? (deps.chat.bots.find((known) => known.id === chat.bot) ?? null)
        : null;
      const knownComputer =
        knownBot !== null
          ? (deps.chat.computers.find((known) => known.id === knownBot.computer) ?? null)
          : null;
      deps.updateChat({
        activeChat: chat,
        activeGroup: group,
        messages: [],
        hasEarlierMessages: false,
        olderCursor: null,
        detachedMessageIds: [],
        loadingEarlierMessages: false,
        ...conversationLoadPatch("loading"),
        files: {},
        approvals: [],
        groupApprovals: deps.chat.groupApprovals,
        credentials: [],
        activeBot: knownBot,
        activeComputer: knownComputer,
        submitting: false,
        queue: null,
        deciding: null,
        answering: null,
      });
      deps.updateShell({ error: null });
      // A Group or Board Card names the machine it runs on and may ask that
      // machine's owner to allow every Bot there, so opening one loads the
      // owner's Computer list. A Chat's Bot page already loads it, and a shared
      // Bot's page never sends the Bot owner's commands.
      if (isGroup(conversation) || deps.isBoardConversation(conversation.id)) {
        void deps.refreshComputers();
      }
      deps.setFocus(focus ?? null);
      deps.setFocusMessage(message ?? null);
      // Capture the read watermark BEFORE clearing local main-stream unread so
      // the stream can draw the "New since last visit" divider above the first
      // unread Message. For 1:1 Chats (which have no non-stream tabs), clear
      // optimistically right away while the tab is visible; for Groups, defer
      // until after `conversation_read` so ChatView's effect has reported
      // whether the Group opened on its stream or on Threads/Board/Canvas.
      const wasManualUnread = deps.chat.manualUnread[conversation.id] === true;
      let optimisticallyRead = false;
      if (!isGroup(conversation) && isTabVisible()) {
        optimisticallyRead = true;
        deps.captureOpenReadSeq?.(conversation.id);
        deps.noteConversationRead(conversation.id);
        if (deps.markConversationRead) {
          deps.markConversationRead(conversation.id);
        } else {
          deps.setChatState((draft) => {
            draft.unread[conversation.id] = false;
          });
        }
      }
      deps.finishInitialOpen();
      let messages: Message[];
      let hasMore = false;
      let olderCursor: string | null = null;
      let detachedMessageIds: string[] = [];
      let approvals: GroupApproval[];
      let answered: Conversation;
      let files: FileSummary[] = [];
      let bot: BotResult | null = null;
      let vault: VaultList | null = null;
      let questions: QuestionView[] | null = null;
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
        messages = page.messages;
        hasMore = page.has_more;
        olderCursor = page.older_cursor ?? null;
        approvals = cards;
        answered = { ...conversation, ...shown };
        files = listed;
        questions = asked;
        vault = requests;
      } else {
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
        messages = page.messages;
        hasMore = page.has_more;
        olderCursor = page.older_cursor ?? null;
        files = listed;
        approvals = cards;
        bot = known;
        vault = credentials;
        questions = asked;
        answered = bot?.chat ? { ...conversation, ...bot.chat } : conversation;
      }
      if (generation !== deps.epochs.run()) return;
      const computerChanged = computerGeneration !== deps.computerChangeGeneration();
      // The answer about the Bot names its Chat too, and it is the newest word
      // about what that Chat does: the page takes it over the list's copy, so
      // the header, the badge and the composer all read the same projection.
      let shown = deps.withCards(conversation.id, messages);
      if (isGroup(answered)) deps.noteThreads(shown);
      let newestSeq: string | null = null;
      for (const item of shown) {
        if (item.seq === "optimistic") continue;
        if (newestSeq === null || compareSeq(item.seq, newestSeq) > 0) {
          newestSeq = item.seq;
        }
      }
      const canAutoReadAfterLoad =
        isTabVisible() && (!isGroup(answered) || (deps.isGroupStreamVisible?.() ?? true));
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
          if (!optimisticallyRead) {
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
        const isManualUnread = wasManualUnread || deps.chat.manualUnread[answered.id] === true;
        if (!optimisticallyRead) {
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
      // The Conversation's answer names every Subagent working in it: the page
      // records those Runs and the titles their parents gave them before any
      // live event can refer to one.
      deps.seedBackground(answered.id, answered.background);
      let linked = message ? shown.find((known) => known.id === message) : undefined;
      if (message && !linked) {
        try {
          const raw = isGroup(answered)
            ? await deps.commands.command("conversation_read", {
                conversation: answered.id,
                message,
              })
            : await deps.commands.command("chat_read", { chat: answered.id, message });
          if (generation !== deps.epochs.run()) return;
          const found = unpackMessagePage(raw).messages.find((known) => known.id === message);
          if (found) {
            linked = found;
            if (!isGroup(answered)) {
              // The deep-linked Message is prepended ahead of the latest page;
              // the unloaded Messages between them cannot be proven absent.
              detachedMessageIds = [...detachedMessageIds, found.id];
              shown = prependEarlierMessages(shown, deps.attachCards([found]));
            }
          }
        } catch {
          // A missing deep-link target falls through cleanly without blocking the Conversation.
        }
      }
      const deepThread = thread ?? (linked ? (linked.thread_id ?? linked.id) : null);
      if (deepThread && isGroup(answered)) {
        const state = {
          ...(history.state ?? {}),
          chat: answered.id,
          nehaOverlay: { kind: "thread", thread: deepThread },
        };
        // The Group entry stays underneath the Thread on a phone, so one Back
        // closes the Thread and returns to the Group instead of the roster.
        if (deps.isMobile()) history.pushState(state, "");
        else history.replaceState(state, "");
      }
      if (questions) deps.adoptQuestions(questions);
      deps.updateChat({
        ...(isGroup(answered) ? { activeGroup: answered } : { activeChat: answered }),
        messages: shown,
        hasEarlierMessages: hasMore,
        olderCursor,
        detachedMessageIds,
        loadingEarlierMessages: false,
        approvals: !isGroup(answered)
          ? mergeApprovals(
              approvals.filter((card): card is Approval => !isAudienceApproval(card)),
              deps.chat.approvals,
            )
          : [],
        activeBot: isGroup(answered) ? null : (bot?.bot ?? knownBot),
        // A BotShow answer that started before an ephemeral Computer notice is
        // older than that notice. Leave the snapshot empty until calibration
        // rereads it rather than committing the stale answer.
        activeComputer: computerChanged ? null : (bot?.computer ?? knownComputer),
      });
      committed = true;
      rememberApprovalSeqs(
        deps.setChatState,
        approvals.filter((card): card is Approval => !isAudienceApproval(card)),
      );
      if (computerChanged) void deps.refreshOpenComputers();
      deps.applyApprovalEvents();
      deps.applyRequestEvents();
      if (isGroup(answered)) {
        deps.setChatState((draft) => {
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
        adoptChatCredentials(deps.setChatState, vault.requests);
        deps.applyRequestEvents();
      }
      // The Cards are mounted now. A focus a link or notification named was set
      // before this Chat's reads answered, so ask for it again while the Cards
      // are here: a Card that was not in the stream at the first ask still
      // takes the focus the notification promised.
      if (focus) {
        deps.setFocus(null);
        deps.setFocus(focus);
      }
      if (message) {
        deps.setFocusMessage(null);
        deps.setFocusMessage(message);
      }
      // The Space's word about why this Chat waits for its screen, when it
      // names a Run and a wait: the page renders the Card from the record and
      // answers it against that Run. A Chat that no longer waits forgets one.
      if (
        !isGroup(answered) &&
        answered.active_run !== null &&
        !deps.isSubagentRun(answered.active_run)
      ) {
        deps.noteRun(answered.active_run, answered.id, answered.bot);
        setWait(deps.setChatState, answered.active_run, answered.waiting ?? null);
      } else if (isGroup(answered)) {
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
      mergeFiles(deps.setChatState, files);
      const restored =
        !isGroup(answered) && answered.bot_usable === false
          ? true
          : await deps.restoreRun(answered, shown, generation);
      if (!restored && deps.isCurrentChat(conversation, generation)) {
        // The Space named another Run while the first answer was in flight.
        // Read the current projection instead of revealing a stream whose
        // Activity was cleared or still belongs to the superseded Run.
        const currentConversation = deps.activeConversation();
        if (currentConversation) await deps.refreshActive(currentConversation, generation);
        await deps.settleCurrentRun(generation);
      }
      if (generation !== deps.epochs.run()) return;
      outcome = "ready";
    } catch (reason) {
      if (generation !== -1 && generation === deps.epochs.run()) {
        outcome = committed ? "ready" : "failed";
        deps.updateShell({ error: reason });
      }
    } finally {
      // The latest selection always settles its own load state, even when its
      // active Conversation was changed underneath it; an older generation
      // leaves the newer selection's state alone.
      if (generation !== -1 && generation === deps.epochs.run() && outcome !== null) {
        deps.updateChat(conversationLoadPatch(outcome));
      }
    }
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

  function retireActiveChat() {
    // The deleted Bot's Chat stops being readable even when another shell
    // surface stays open. This retires the Conversation without changing the
    // shell view or counting as the reader's navigation.
    deps.resetGroupStreamVisible?.();
    deps.handOffChat(null);
    deps.epochs.bumpRun();
    deps.dropFollowed();
    deps.clearActivities();
    if (deps.chat.activeChat) deps.forgetChat(deps.chat.activeChat.id);
    deps.updateChat({
      activeChat: null,
      activeGroup: null,
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
      loadingEarlierMessages: false,
      ...conversationLoadPatch("idle"),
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
    deps.epochs.bumpNavigation();
    retireActiveChat();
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
    loadEarlierMessages,
    readQuoteSource,
    retireActiveChat,
    backToList,
    closeChat,
  };
}
