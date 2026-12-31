// Creating, refreshing and deleting Bots: the roster read, the private Chat
// cleanup a deletion leaves behind, and the landing the User sees afterwards.
import type { StoreSetter } from "solid-js";
import type {
  Bot,
  BotCreateResult,
  BotPicture,
  Chat,
  Commands,
  Model,
  Provider,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { isWaitingApproval } from "@/shared/lib/chat";
import { orderBots } from "@/shared/lib/domain";
import { invalidArgumentReason, isInvalidArgument, messageFor } from "@/shared/lib/errors";
import { modelUsable } from "@/shared/lib/models";
import {
  type BotTemplateImportArgs,
  type BotTemplateImportResult,
  botTemplateImport,
  templateErrorText,
} from "./botTemplate";
import { createRefreshDebounce } from "./refreshDebounce";
import type { ChatRouteScreen, ChatView } from "./runtime";
import type { RuntimeEpochs } from "./runtimeEpochs";
import type { ChatState } from "./store";

// Whether the Space has a Model a new Bot can run with: the Space's default,
// or a usable Personal Model while the Space allows Personal Providers.
export function canCreateBotWith(
  models: readonly Model[],
  providers: readonly Provider[],
  allowPersonalProviders: boolean,
): boolean {
  return (
    models.some((model) => model.is_default && (model.scope ?? "space") !== "personal") ||
    (allowPersonalProviders &&
      models.some((model) => model.scope === "personal" && modelUsable(model, providers)))
  );
}

// The Model a new Bot binds to when the Space has no default Model but a
// usable Personal Model is allowed: the first tool-capable one, else the first
// usable one. A Bot created in that Space then runs instead of waiting for
// setup, and a Space with a default keeps following it.
export function personalBotModel(
  models: readonly Model[],
  providers: readonly Provider[],
  allowPersonalProviders: boolean,
): string | undefined {
  const hasSpaceDefault = models.some(
    (model) => model.is_default && (model.scope ?? "space") !== "personal",
  );
  if (!allowPersonalProviders || hasSpaceDefault) return undefined;
  const usable = models.filter(
    (model) => model.scope === "personal" && modelUsable(model, providers),
  );
  return (usable.find((model) => model.tools) ?? usable[0])?.id;
}

export interface BotActionsDeps {
  commands: Commands;
  epochs: RuntimeEpochs;
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  updateShell(patch: { error?: unknown; busy?: boolean }): void;
  accountId(): string | null;
  providers(): Provider[];
  bumpBotsGeneration(): void;
  publishChatList(chats: Chat[]): Chat | undefined;
  closeBotPage(): void;
  restoreActiveBot(chat: Chat): Promise<void>;
  seedChats(chats: Chat[]): void;
  setView(view: ChatView): void;
  remember(screen: ChatRouteScreen, force?: boolean): void;
  selectChat(chat: Chat): Promise<void>;
  isMobile(): boolean;
  view(): ChatView;
  settingsOpen(): boolean;
  searchOpen(): boolean;
  pageBotId(): string | null;
  updateBot(patch: Record<string, unknown>, options?: { surfaceError?: boolean }): Promise<boolean>;
  reloadPageBot(bot: string): Promise<void>;
  refreshGroups(): Promise<void>;
  setPageEvents(update: (count: number) => number): void;
  setBoardEvents(update: (count: number) => number): void;
  backToList(): void;
  openBotChat(bot: Bot): Promise<void>;
  retireActiveChat(): void;
  setScreenOpen(open: boolean): void;
}

export function createBotActions(deps: BotActionsDeps) {
  // Creates a Bot from a `.neha-bot` template digest the caller already
  // uploaded and previewed. The Space validates, scans, and creates the Bot and
  // its Chat atomically; the list is re-read so the new Bot and Chat exist in
  // the shell before the Chat opens.
  async function openImportedBot(result: BotTemplateImportResult): Promise<void> {
    await refreshBots();
    const imported = deps.chat.bots.find((known) => known.id === result.bot);
    if (imported) await deps.openBotChat(imported);
    else deps.setView("chats");
  }

  async function importBotTemplate(
    args: BotTemplateImportArgs,
    onImported?: (result: BotTemplateImportResult) => void,
  ): Promise<string | null> {
    deps.updateShell({ busy: true, error: null });
    let result: BotTemplateImportResult;
    try {
      result = await botTemplateImport(deps.commands, args);
    } catch (reason) {
      const said = templateErrorText(reason);
      deps.updateShell({ busy: false, error: said });
      return said;
    }
    onImported?.(result);
    await openImportedBot(result);
    deps.updateShell({ busy: false });
    return null;
  }

  // A deleted Bot leaves no details or private Chat. Its Group Messages stay;
  // the refreshed Group projection carries the name tombstone that renders them.
  let deletedBotCleanup: { bot: string; promise: Promise<void> } | null = null;
  const deletedBotLandings = new Map<string, Promise<void>>();
  const landedDeletedBots = new Set<string>();
  // Each Bot roster answer belongs to the read that asked for it. A newer
  // read (a write's confirmation, a later event burst, a clean-up) replaces
  // the state, and an older answer that lands later is dropped.
  let botsRefreshGeneration = 0;

  async function createBot(
    name: string,
    computer?: string,
    picture?: BotPicture,
    instructions?: string,
    description?: string,
    model?: string,
  ): Promise<string | null> {
    deps.updateShell({ busy: true, error: null });
    let created: BotCreateResult;
    try {
      created = await deps.commands.command("bot_create", {
        name,
        ...(model === undefined ? {} : { model }),
        ...(computer === undefined ? {} : { computer }),
        ...(picture === undefined ? {} : { picture }),
        ...(instructions === undefined || instructions.trim() === "" ? {} : { instructions }),
        ...(description === undefined || description.trim() === "" ? {} : { description }),
      });
    } catch (reason) {
      // The Space never confirmed the Bot, so the form may ask again.
      // A refused value names what to fix: the Space's own sentence, or the
      // generic invalid-value sentence when it gave none.
      const detail = invalidArgumentReason(reason);
      const invalid = detail !== null || isInvalidArgument(reason);
      const said = detail ?? (invalid ? t("error.invalid") : messageFor(reason));
      deps.updateShell({ busy: false, error: said });
      return said;
    }
    // The answer names the Chat by identity: the Space had not projected it
    // yet, so all the page holds of it is its name, and the Bot's own answer —
    // read when the Chat opens — and the events the create appended are what
    // project it.
    const opened = created.chat as Chat;
    deps.seedChats([opened]);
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
    deps.seedChats([opened]);
    deps.updateChat({
      bots: orderBots([...deps.chat.bots, createdBot]),
      chats: [...deps.chat.chats, opened].sort((left, right) => left.id.localeCompare(right.id)),
    });
    deps.updateShell({ busy: false });
    // The Chat the Space opened with the Bot is the one that opens, the way the
    // first run's own create leaves the User in it, from wherever the create was
    // asked for.
    deps.setView("chats");
    // Opening that Chat is a step of its own the way choosing it is, so the
    // phone's history records the screen it lands on: a reload after a create
    // stays in the new Bot's Chat, and Back returns to the list it was made
    // from rather than to an entry that still names that list.
    deps.remember({
      chat: opened.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
    });
    await deps.selectChat(opened);
    return null;
  }

  async function readBots(options: { retireMissing?: boolean } = {}): Promise<boolean> {
    const generation = ++botsRefreshGeneration;
    try {
      const [botRead, chatRead] = await Promise.allSettled([
        deps.commands.command("bot_list"),
        deps.commands.command("chat_list"),
      ]);
      if (botRead.status === "rejected") return false;
      if (generation !== botsRefreshGeneration) return false;
      const bots = botRead.value;
      const chats = chatRead.status === "fulfilled" ? chatRead.value : null;
      const listed = orderBots(bots);
      const page = deps.chat.pageBot;
      const refreshedPage =
        page === null ? null : (listed.find((bot) => bot.id === page.id) ?? page);
      // The open Chat reads its Bot from activeBot, which this read also keeps
      // current: another client's Model change, or this client's own write,
      // must reach the composer rather than waiting for a reload.
      const active = deps.chat.activeBot;
      const refreshedActive =
        active === null ? null : (listed.find((bot) => bot.id === active.id) ?? active);
      deps.updateChat({
        bots: listed,
        ...(refreshedActive === active ? {} : { activeBot: refreshedActive }),
        ...(refreshedPage === page ? {} : { pageBot: refreshedPage }),
      });
      deps.bumpBotsGeneration();
      const reading = deps.chat.activeChat;
      const refreshedReading = chats === null ? undefined : deps.publishChatList(chats);
      if (refreshedReading?.bot_usable === false) {
        if (reading !== null && deps.pageBotId() === reading.bot) {
          deps.setView("chats");
          deps.closeBotPage();
        }
      } else if (
        reading !== null &&
        refreshedReading !== undefined &&
        deps.chat.activeBot === null
      ) {
        await deps.restoreActiveBot(refreshedReading);
      }
      if (
        reading !== null &&
        chats !== null &&
        refreshedReading === undefined &&
        !bots.some((bot) => bot.id === reading.bot) &&
        options.retireMissing !== false
      ) {
        // The Bot and its Chat both left the record, so no retained row remains.
        deps.setScreenOpen(false);
        deps.retireActiveChat();
      }
      // Another client may have moved the Bot whose Chat is open: the Chat's
      // Computer follows the Bot, so its screen panel ends instead of showing
      // the desktop the Bot left. The panel closes on the Computer's id, so a
      // Computer this page has not read yet still ends the old watch.
      const open = deps.chat.activeChat?.bot ?? null;
      const moved = open === null ? null : (bots.find((bot) => bot.id === open) ?? null);
      if (moved !== null && moved.computer !== deps.chat.activeComputer?.id) {
        deps.setScreenOpen(false);
        const computer = deps.chat.computers.find((known) => known.id === moved.computer) ?? null;
        if (computer !== null) deps.updateChat({ activeComputer: computer });
      }
      return true;
    } catch {
      // A failed read keeps the list the page already shows.
      return false;
    }
  }

  const coalescedBots = createRefreshDebounce(
    () => readBots(),
    () => false,
  );

  // A record-driven burst asks for one roster read once the window closes; a
  // caller that needs the answer now (a write, an import, a clean-up) starts
  // the read at once.
  function refreshBots(
    options: { retireMissing?: boolean; coalesce?: boolean } = {},
  ): Promise<boolean> {
    if (options.coalesce === true) return coalescedBots.schedule();
    return readBots(options);
  }

  async function cleanupBotDeleted(bot: string): Promise<void> {
    if (deletedBotCleanup?.bot === bot) return deletedBotCleanup.promise;
    const promise = (async () => {
      const chats = deps.chat.chats.filter((chat) => chat.bot === bot).map((chat) => chat.id);
      deps.updateChat({
        bots: deps.chat.bots.filter((known) => known.id !== bot),
        chats: deps.chat.chats.filter((chat) => chat.bot !== bot),
        ...(deps.chat.activeBot?.id === bot ? { activeBot: null, activeComputer: null } : {}),
      });
      deps.setChatState((draft) => {
        for (const id of chats) {
          delete draft.previews[id];
          delete draft.unread[id];
          delete draft.drafts[id];
          delete draft.draftEdits[id];
          delete draft.draftQuotes[id];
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
      if (deps.pageBotId() === bot || deps.chat.pageBot?.id === bot) {
        deps.closeBotPage();
      }
      if (deps.chat.activeChat?.bot === bot) {
        deps.setScreenOpen(false);
        deps.retireActiveChat();
      }
      // Pages authored by the Bot are gone. Every open Card and viewer re-reads
      // through its access-checked route and settles on the private/closed state.
      deps.setPageEvents((count) => count + 1);
      // Open standalone Boards refresh to pick up the deleted-Bot tombstone
      // even when the Bot's Board Grant had already been revoked earlier.
      deps.setBoardEvents((count) => count + 1);
      // A surviving page may still be reading its Bot. Start its guarded reload
      // now so an older answer cannot publish a stale Primary flag after the list.
      const opened = deps.pageBotId() ?? deps.chat.pageBot?.id ?? null;
      const reloadedPage =
        opened === null || opened === bot ? Promise.resolve() : deps.reloadPageBot(opened);
      await Promise.all([
        refreshBots({ retireMissing: false }),
        deps.refreshGroups(),
        reloadedPage,
      ]);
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
      deps.setView("chats");
      if (deps.isMobile()) {
        deps.backToList();
        return;
      }
      const next = deps.chat.bots.find((known) => known.primary === true) ?? deps.chat.bots[0];
      if (next) await deps.openBotChat(next);
      else deps.backToList();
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
    const chatOpen = deps.chat.activeChat?.bot === bot;
    const panelOpen = deps.pageBotId() === bot || deps.chat.pageBot?.id === bot;
    const navigation = deps.epochs.navigation();
    await cleanupBotDeleted(bot);
    const chatsVisible = deps.view() === "chats" && !deps.settingsOpen() && !deps.searchOpen();
    if (
      confirmed ||
      ((chatOpen || panelOpen) && navigation === deps.epochs.navigation() && chatsVisible)
    ) {
      await landBotDeleted(bot);
    }
  }

  async function deleteBot(bot: string): Promise<string | null> {
    const known =
      deps.chat.bots.find((candidate) => candidate.id === bot) ??
      (deps.pageBotId() === bot ? deps.chat.pageBot : null) ??
      (deps.chat.activeBot?.id === bot ? deps.chat.activeBot : null);
    if (!known || known.owner !== deps.accountId()) return t("error.generic");
    deps.updateShell({ error: null });
    try {
      await deps.commands.command("bot_delete", { bot: known.id });
      await applyBotDeleted(known.id, true);
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function saveBotInstructions(text: string): Promise<boolean> {
    const trimmed = text.trim();
    return deps.updateBot(
      trimmed === "" ? { clear_instructions: true } : { instructions: trimmed },
    );
  }

  // A description is one line; the empty field clears it the way it clears the
  // instructions, and a non-empty one is trimmed before it names the Bot.
  async function saveBotDescription(text: string): Promise<boolean> {
    const trimmed = text.trim();
    return deps.updateBot(trimmed === "" ? { clear_description: true } : { description: trimmed });
  }

  async function saveBotModel(model: string | null, thinking: ThinkingLevel | null) {
    const patch: Record<string, unknown> = {};
    if (model !== (deps.chat.pageBot?.model ?? null)) {
      if (model === null) patch.reset_model = true;
      else patch.model = model;
    }
    if (thinking !== (deps.chat.pageBot?.thinking ?? null)) {
      if (thinking === null) patch.reset_thinking = true;
      else patch.thinking = thinking;
    }
    if (Object.keys(patch).length === 0) return true;
    return deps.updateBot(patch);
  }

  function reset(): void {
    botsRefreshGeneration += 1;
    coalescedBots.reset();
  }

  return {
    createBot,
    importBotTemplate,
    openImportedBot,
    refreshBots,
    cleanupBotDeleted,
    landBotDeleted,
    applyBotDeleted,
    deleteBot,
    saveBotDescription,
    saveBotInstructions,
    saveBotModel,
    reset,
  };
}

export type BotActions = ReturnType<typeof createBotActions>;
