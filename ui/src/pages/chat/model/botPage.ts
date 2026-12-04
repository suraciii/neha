// One Bot's details page: its reads, writes, and the order their answers may
// be adopted in. The runtime owns the command connection; this module owns the
// page generation and the memory-read ordering that keep a late answer from
// replacing the Bot the User has opened since.

import { type Accessor, createSignal } from "solid-js";
import type {
  Bot,
  BotAccess,
  Computer,
  McpServer,
  MemoryList,
  Model,
  Rule,
  Skill,
  User,
} from "@/shared/api";
import { emptyMemories } from "./panels";
import type { ChatState } from "./store";

// The Bot page without its memory answer. Models belong to the Space's catalog
// as well as the owner's page, so the page decides where a read publishes them.
export interface BotPageRead {
  page: {
    pageBot: Bot;
    pageComputer: Computer | null;
    computers: Computer[];
    models: Model[];
    rules: Rule[];
    pageUsers: User[];
    pageSkills: Skill[];
    pageMcps: McpServer[];
  };
  memories: MemoryList;
}

// The memory read's place in the order reads were started. An answer about an
// older record never replaces one the page has already adopted.
export interface BotPageSnapshot extends BotPageRead {
  memoryRead: number;
}

export type BotPageWrite =
  | "bot_update"
  | "user_primary_bot_set"
  | "bot_sharing"
  | "bot_move"
  | "rule_add"
  | "rule_remove"
  | "memory_remove";

// The runtime's network boundary. It performs the commands and returns their
// answers; it makes no decision about which Bot is still open.
export interface BotPageCommands {
  read: (id: string) => Promise<BotPageRead>;
  readMemories: (id: string) => Promise<MemoryList>;
  readRules: (id: string) => Promise<Rule[]>;
  write: (name: BotPageWrite, args: Record<string, unknown>) => Promise<unknown>;
}

export interface BotPageDeps {
  commands: BotPageCommands;
  pageBot: Accessor<Bot | null>;
  viewer: Accessor<string | null>;
  updateChat: (patch: Partial<ChatState>) => void;
  updateSettings: (patch: { managing?: boolean; manageError?: unknown }) => void;
  updateShell: (patch: { models?: Model[] }) => void;
  refreshBots: () => Promise<void>;
}

// Where one read's Models are published. A reload only replaces the catalog for
// the Bot's owner; an owner's write replaces it; a sharing change keeps the
// Models with the page answer, as that path always has.
type ModelPublication = "owner" | "shell" | "page";

export function createBotPage(deps: BotPageDeps) {
  const { commands, pageBot, viewer, updateChat, updateSettings, updateShell, refreshBots } = deps;
  const [pageBotId, setPageBotId] = createSignal<string | null>(null);

  // Which opening of a Bot page the User is on. A write that lands after they
  // opened another Bot belongs to the page they left, so every answer checks
  // this before it writes: the User may have moved on while it was on its way.
  // It counts openings rather than naming a Bot, so opening the same Bot again
  // drops what the first opening asked for. Nothing renders from it, so it is a
  // plain count rather than a signal.
  let pageGen = 0;
  // Several event-driven refreshes may overlap on the same open Bot. Only the
  // newest full-page read may publish, so a slow older answer cannot replace
  // newer Skill, MCP, or Bot state.
  let pageReads = 0;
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
  // answer takes its place in the order memory answers are started, so an
  // event's read that leaves later can land first without being overwritten.
  async function readPage(id: string): Promise<BotPageSnapshot> {
    const memoryRead = ++memoryReads;
    const read = await commands.read(id);
    return { ...read, memoryRead };
  }

  // Adopts one complete page answer. The generation is checked by the caller
  // both before and after this read; only the model publication differs by the
  // action that asked for it.
  function adopt(read: BotPageSnapshot, models: ModelPublication) {
    const { models: readModels, ...page } = read.page;
    updateChat(models === "page" ? read.page : page);
    // A Bot another User owns hides its Space's Models from this reader. The
    // catalog the roster and Settings read is the Space's own answer, so a
    // shared Bot's empty list does not replace it.
    if (models === "shell" || (models === "owner" && read.page.pageBot.owner === viewer())) {
      updateShell({ models: readModels });
    }
    updateSettings({ managing: false });
    showMemories(read.memoryRead, read.memories);
    // A memory change that landed while this read was on its way is newer
    // than its answer, so the page reads memory once more.
    if (memoryStale) void refreshMemories();
  }

  // Opens one Bot's page: the Bot, its Computer, the Computers it may move to,
  // its Models, and its rules.
  async function selectPageBot(bot: Bot) {
    invalidateBotReads();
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

  // Reads the Bot page again from the Space. A read that lands after the User
  // opened another Bot is dropped.
  async function reloadPageBot(id: string) {
    const gen = pageGen;
    const readGen = ++pageReads;
    updateSettings({ managing: true });
    try {
      const read = await readPage(id);
      if (gen !== pageGen || readGen !== pageReads) return;
      adopt(read, "owner");
    } catch (reason) {
      if (gen !== pageGen || readGen !== pageReads) return;
      updateSettings({ manageError: reason, managing: false });
    }
  }

  // Sends one Bot change and reads the Bot again, so the page shows what the
  // Space holds. It answers whether the Space accepted the change.
  async function updateBot(patch: Record<string, unknown>): Promise<boolean> {
    const id = pageBot()?.id;
    if (!id) return false;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.write("bot_update", { bot: id, ...patch });
      // A write that lands after the User opened another Bot is dropped: the
      // page it would write belongs to a Bot the User is no longer reading. The
      // answer is checked again before the page is written, because the User
      // may have moved on while the second read was on its way.
      if (gen !== pageGen) return false;
      const readGen = ++pageReads;
      const read = await readPage(id);
      if (gen !== pageGen || readGen !== pageReads) return false;
      // A shared Bot's read carries no Models. The shell keeps the Space's
      // list, so a switch made from another Bot's row cannot empty it.
      adopt(read, "owner");
      await refreshBots();
      return true;
    } catch (reason) {
      if (gen !== pageGen) return false;
      updateSettings({ manageError: reason, managing: false });
      return false;
    }
  }

  // The Primary Bot is a User setting, but the details panel is where the owner
  // changes it. The page and the roster read the same projection after the write.
  async function setPrimaryBot(bot: string | null): Promise<boolean> {
    const known = pageBot();
    // A roster row sets the slot without its page being open, and may clear it
    // while another Bot's page is. The Space checks the target is owned.
    if (!known) {
      updateSettings({ managing: true, manageError: null });
      try {
        await commands.write("user_primary_bot_set", { bot });
        updateSettings({ managing: false });
        await refreshBots();
        return true;
      } catch (reason) {
        updateSettings({ managing: false });
        return false;
      }
    }
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.write("user_primary_bot_set", { bot });
      if (gen !== pageGen) return false;
      const readGen = ++pageReads;
      const read = await readPage(known.id);
      if (gen !== pageGen || readGen !== pageReads) return false;
      // A shared Bot's read carries no Models. The shell keeps the Space's
      // list, so a switch made from another Bot's row cannot empty it.
      adopt(read, "owner");
      await refreshBots();
      return true;
    } catch (reason) {
      if (gen !== pageGen) return false;
      updateSettings({ manageError: reason, managing: false });
      return false;
    }
  }

  // Changes who else may use the Bot. Only the owner's page offers this, and
  // the Space answers with the Bot as its owner sees it, so the page reads the
  // Bot and the roster again.
  async function updateBotAccess(access: BotAccess): Promise<boolean> {
    const id = pageBot()?.id;
    if (!id) return false;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.write("bot_sharing", { bot: id, access });
      if (gen !== pageGen) return false;
      const readGen = ++pageReads;
      const read = await readPage(id);
      if (gen !== pageGen || readGen !== pageReads) return false;
      adopt(read, "page");
      await refreshBots();
      return true;
    } catch (reason) {
      if (gen !== pageGen) return false;
      updateSettings({ manageError: reason, managing: false });
      return false;
    }
  }

  async function moveBotTo(computer: string) {
    const id = pageBot()?.id;
    if (!id) return;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.write("bot_move", { bot: id, computer });
      if (gen !== pageGen) return;
      const readGen = ++pageReads;
      const read = await readPage(id);
      if (gen !== pageGen || readGen !== pageReads) return;
      adopt(read, "shell");
      await refreshBots();
    } catch (reason) {
      if (gen !== pageGen) return;
      updateSettings({ manageError: reason, managing: false });
    }
  }

  // Reads one Bot's rules again, so a change shows without a page reload. A
  // read that lands after the User opened another Bot is dropped.
  async function refreshRules() {
    const id = pageBot()?.id;
    if (!id) return;
    const gen = pageGen;
    try {
      const rules = await commands.readRules(id);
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
      await commands.write(name, args);
      if (gen !== pageGen) return;
      const rules = await commands.readRules(id);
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
    const id = pageBot()?.id;
    if (!id) return;
    await writeRule(id, "rule_add", { bot: id, ...rule });
  }

  async function removeRule(rule: string) {
    const id = pageBot()?.id;
    if (!id) return;
    await writeRule(id, "rule_remove", { rule });
  }

  // A memory change names its Bot only when it adds an entry; a removal belongs
  // to the Bot whose page is open. A page that is still opening reads once more
  // after its first answer, because that answer may predate the event.
  function memoryChanged(changed: string | null): void {
    const opened = pageBotId();
    if (opened === null || changed === null || changed === opened) {
      memoryStale = true;
      if (opened !== null) void refreshMemories();
    }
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
          const memories = await commands.readMemories(id);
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
    const id = pageBot()?.id;
    if (!id) return;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.write("memory_remove", { bot: id, memory });
      if (gen !== pageGen) return;
      // The removal's read takes its place behind any read already on its way,
      // so an older answer cannot bring the entry back.
      const read = ++memoryReads;
      const memories = await commands.readMemories(id);
      if (gen !== pageGen) return;
      showMemories(read, memories);
      updateSettings({ managing: false });
    } catch (reason) {
      if (gen !== pageGen) return;
      updateSettings({ manageError: reason, managing: false });
    }
  }

  // Closes the page and rejects every answer still on its way.
  function closeBotPage(): void {
    invalidateBotReads();
    setPageBotId(null);
    updateChat({
      pageBot: null,
      pageComputer: null,
      rules: [],
      memories: emptyMemories(),
    });
    updateSettings({ manageError: null });
  }

  function invalidateBotReads(): void {
    pageGen += 1;
    pageReads += 1;
  }

  return {
    pageBotId,
    setPageBotId,
    selectPageBot,
    reloadPageBot,
    closeBotPage,
    invalidateBotReads,
    updateBot,
    setPrimaryBot,
    updateBotAccess,
    moveBotTo,
    refreshRules,
    addRule,
    removeRule,
    memoryChanged,
    refreshMemories,
    removeMemory,
  };
}
