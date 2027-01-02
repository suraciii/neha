// One Bot's details page: its reads, writes, and the order their answers may
// be adopted in. The runtime owns the command connection; this module owns the
// page generation and the memory-read ordering that keep a late answer from
// replacing the Bot the User has opened since.

import { type Accessor, createSignal } from "solid-js";
import type {
  Bot,
  BotAccess,
  CommandArgs,
  CommandCall,
  Computer,
  InstalledPlugin,
  McpServer,
  MemoryList,
  Model,
  Rule,
  Skill,
  User,
} from "@/shared/api";
import type { WriteOutcome } from "@/shared/lib/errors";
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
    pagePackages: InstalledPlugin[];
    pageComputeSupported: boolean;
  };
  memories: MemoryList;
}

// The memory and rule reads' places in the order reads were started. An answer
// about an older record or rule list never replaces one the page has already
// adopted.
export interface BotPageSnapshot extends BotPageRead {
  memoryRead: number;
  ruleRead: number;
}

// One client-side memory write: add an entry, or replace the entry it names.
// The scope is the one the caller writes, and `scope_id` stays null for the
// owner and User scopes, where the Space derives the Chat from the caller.
export type MemorySave = Omit<Extract<CommandCall, { name: "memory_save" }>["args"], "bot">;

export type BotPageWrite =
  | "bot_update"
  | "bot_sharing"
  | "bot_move"
  | "bot_mcp_enable"
  | "bot_mcp_disable"
  | "bot_mcp_credential_set"
  | "bot_mcp_credential_clear"
  | "bot_skill_enable"
  | "bot_skill_disable"
  | "rule_add"
  | "rule_remove"
  | "memory_save"
  | "memory_remove";

// The runtime's network boundary. It performs the commands and returns their
// answers; it makes no decision about which Bot is still open.
export interface BotPageCommands {
  read: (id: string) => Promise<BotPageRead>;
  readMemories: (id: string) => Promise<MemoryList>;
  readRules: (id: string) => Promise<Rule[]>;
  write: <K extends BotPageWrite>(name: K, args: CommandArgs<K>) => Promise<unknown>;
}

export interface BotPageDeps {
  commands: BotPageCommands;
  pageBot: Accessor<Bot | null>;
  viewer: Accessor<string | null>;
  updateChat: (patch: Partial<ChatState>) => void;
  updateSettings: (patch: { managing?: boolean; manageError?: unknown }) => void;
  updateShell: (patch: { models?: Model[] }) => void;
  refreshBots: () => Promise<boolean>;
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
  // The newest rules read a Bot page asked for. A rule event's read can
  // overlap a write's or a full-page read, and the answers may land in any
  // order; only the newest may replace the list. Full-page reads carry the
  // Bot's rules too, so they take a place in this order as they start.
  let ruleReads = 0;
  // A batch removal raises a rule event for every rule it removes. While the
  // batch runs, that event's read would show the half-removed list; the read
  // after the loop covers every removal. The count belongs to the Bot being
  // removed from, so opening another Bot during the batch still reads the
  // opened Bot's rules, and overlapping batches for one Bot keep suppressing
  // its events until the last one ends.
  const batchRemovingRules = new Map<string, number>();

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
  // and rule answers take their places in the order reads are started, so an
  // event's read that leaves later can land first without being overwritten.
  async function readPage(id: string): Promise<BotPageSnapshot> {
    const memoryRead = ++memoryReads;
    const ruleRead = ++ruleReads;
    const read = await commands.read(id);
    return { ...read, memoryRead, ruleRead };
  }

  // Adopts one complete page answer. The generation is checked by the caller
  // both before and after this read; only the model publication differs by the
  // action that asked for it. The snapshot's rules are published only when no
  // newer rule read has started since it did; otherwise the newer read owns
  // the list and this answer still adopts every other page field.
  function adopt(read: BotPageSnapshot, models: ModelPublication) {
    const { models: readModels, rules: readRules, ...page } = read.page;
    const published = models === "page" ? { ...page, models: readModels } : page;
    updateChat(read.ruleRead === ruleReads ? { ...published, rules: readRules } : published);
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
  // Space holds. It answers whether the Space accepted the change and, when
  // it did not, keeps the refusal for a caller whose field names the reason.
  async function updateBotOutcome(
    patch: Record<string, unknown>,
    options?: { surfaceError?: boolean },
  ): Promise<WriteOutcome> {
    const id = pageBot()?.id;
    if (!id) return { ok: false, error: null };
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.write("bot_update", { bot: id, ...patch });
    } catch (reason) {
      if (gen !== pageGen) return { ok: false, error: reason };
      updateSettings({
        ...(options?.surfaceError === false ? {} : { manageError: reason }),
        managing: false,
      });
      return { ok: false, error: reason };
    }
    // The acknowledged command is the save result. A later event read may
    // already have refreshed this page, and a read may belong to a page the
    // User left; neither turns an accepted write into a refusal.
    if (gen === pageGen) {
      await reloadPageBot(id);
      if (gen === pageGen) await refreshBots();
    }
    return { ok: true };
  }

  // Sends one Bot change and reads the Bot again, so the page shows what the
  // Space holds. It answers whether the Space accepted the change.
  async function updateBot(
    patch: Record<string, unknown>,
    options?: { surfaceError?: boolean },
  ): Promise<boolean> {
    return (await updateBotOutcome(patch, options)).ok;
  }

  // Changes who else may use the Bot. Only the owner's page offers this, and
  // the Space answers with the Bot as its owner sees it, so the page reads the
  // Bot and the roster again. The acknowledged command is the save result; a
  // read an event overtook, a failed read, or a read for a page the User left
  // never turns the save into a refusal. A write refusal belongs beside the
  // sharing controls unless a caller explicitly asks for the page error too.
  async function updateBotAccess(
    access: BotAccess,
    options?: { surfaceError?: boolean },
  ): Promise<WriteOutcome> {
    const id = pageBot()?.id;
    if (!id) return { ok: false, error: null };
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.write("bot_sharing", { bot: id, access });
    } catch (reason) {
      if (gen !== pageGen) return { ok: false, error: reason };
      updateSettings({
        ...(options?.surfaceError === true ? { manageError: reason } : {}),
        managing: false,
      });
      return { ok: false, error: reason };
    }
    // The write landed. The read that follows keeps the sharing answer's
    // Models on the page; a newer read owns the page when an event overtook it.
    if (gen === pageGen) {
      const readGen = ++pageReads;
      try {
        const read = await readPage(id);
        if (gen === pageGen && readGen === pageReads) adopt(read, "page");
      } catch (reason) {
        if (gen === pageGen && readGen === pageReads) {
          updateSettings({ manageError: reason, managing: false });
        }
      }
      if (gen === pageGen) {
        try {
          await refreshBots();
        } catch (reason) {
          // The write already landed; a failed roster read leaves its note
          // without turning the accepted save into a refusal.
          if (gen === pageGen) updateSettings({ manageError: reason });
        }
      }
    }
    return { ok: true };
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
    // Only the Bot whose rules are being removed suppresses its own event
    // reads: another Bot opened during the batch still refreshes its list.
    if (batchRemovingRules.has(id)) return;
    const gen = pageGen;
    const req = ++ruleReads;
    try {
      const rules = await commands.readRules(id);
      if (gen !== pageGen || req !== ruleReads) return;
      updateChat({ rules });
    } catch {
      // A failed read keeps the rules the page already shows.
    }
  }

  // Adds one rule and reads the Bot's rules again, so the change shows without
  // a page reload. A write that lands after the User opened another Bot is
  // dropped: the rule it would add belongs to a Bot the User is not reading,
  // and the rules may have moved on while the second read was on its way.
  async function writeRule<K extends "rule_add">(
    id: string,
    name: K,
    args: CommandArgs<K>,
  ): Promise<boolean> {
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.write(name, args);
    } catch (reason) {
      if (gen !== pageGen) return false;
      updateSettings({ manageError: reason, managing: false });
      return false;
    }
    // The write landed. A read that fails keeps the rows the page already
    // shows, but it does not turn the accepted write into a refusal.
    if (gen !== pageGen) return false;
    const req = ++ruleReads;
    try {
      const rules = await commands.readRules(id);
      if (gen !== pageGen) return false;
      if (req !== ruleReads) {
        // A newer read is on its way and owns the list; the write still landed.
        updateSettings({ managing: false });
        return true;
      }
      updateChat({ rules });
    } catch (reason) {
      // The write landed, so it is not a refusal. The failed refresh still
      // says why the list may be behind, and only the page that wrote clears
      // its own busy state.
      if (gen !== pageGen) return false;
      if (req !== ruleReads) {
        // A newer read owns the list; clear this page's busy state anyway.
        updateSettings({ managing: false });
        return true;
      }
      updateSettings({ manageError: reason, managing: false });
      return true;
    }
    updateSettings({ managing: false });
    return true;
  }

  async function addRule(rule: {
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
    computer?: string | null;
  }): Promise<boolean> {
    const id = pageBot()?.id;
    if (!id) return false;
    return writeRule(id, "rule_add", { bot: id, ...rule });
  }

  // Removes several rules for the open Bot in order and reads its rules once
  // at the end. A rule that is already gone does not stop the remaining
  // removals; the list is still read so the page matches the record.
  async function removeRules(ruleIds: string[]): Promise<boolean> {
    if (ruleIds.length === 0) return true;
    const id = pageBot()?.id;
    if (!id) return false;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    let failed = false;
    let failure: unknown = null;
    batchRemovingRules.set(id, (batchRemovingRules.get(id) ?? 0) + 1);
    try {
      for (const rule of ruleIds) {
        try {
          await commands.write("rule_remove", { rule });
        } catch (reason) {
          failed = true;
          failure = reason;
        }
      }
    } finally {
      const remaining = (batchRemovingRules.get(id) ?? 0) - 1;
      if (remaining > 0) batchRemovingRules.set(id, remaining);
      else batchRemovingRules.delete(id);
    }
    if (gen !== pageGen) return false;
    const req = ++ruleReads;
    try {
      const rules = await commands.readRules(id);
      if (gen !== pageGen) return false;
      if (req === ruleReads) updateChat({ rules });
    } catch (reason) {
      if (gen !== pageGen) return false;
      if (req === ruleReads) {
        updateSettings({ manageError: failure ?? reason, managing: false });
        return !failed;
      }
    }
    if (failed) updateSettings({ manageError: failure, managing: false });
    else updateSettings({ managing: false });
    return !failed;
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

  // Saves one memory entry, then reads the Bot's memory again so the list and
  // the room each kind has left follow. It answers whether the Space accepted
  // the write, so the editor that sent it keeps its draft on a refusal. A write
  // that lands after the User opened another Bot stops before the read: the
  // answer belongs to a page the User is no longer reading.
  async function saveMemory(write: MemorySave): Promise<boolean> {
    const id = pageBot()?.id;
    if (!id) return false;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await commands.write("memory_save", { bot: id, ...write });
    } catch (reason) {
      if (gen !== pageGen) return false;
      updateSettings({ manageError: reason, managing: false });
      return false;
    }
    if (gen !== pageGen) return true;
    // The write committed. A failed read keeps the error, but the editor still
    // clears its draft: retrying the write would only meet the same entry.
    try {
      // The save's read takes its place behind any read already on its way, so
      // an older answer cannot show the list without the entry it wrote.
      const read = ++memoryReads;
      const memories = await commands.readMemories(id);
      if (gen !== pageGen) return true;
      showMemories(read, memories);
    } catch (reason) {
      if (gen !== pageGen) return true;
      updateSettings({ manageError: reason });
    }
    updateSettings({ managing: false });
    return true;
  }

  // Enables or disables one package or standalone MCP/Skill for this Bot in a
  // single managing cycle, then rereads the Bot page so partial or committed
  // writes reflect the Space's authoritative state.
  async function setBotTools(
    serverIds: string[],
    skillIds: string[],
    enabled: boolean,
  ): Promise<boolean> {
    const id = pageBot()?.id;
    if (!id) return false;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    let accepted = true;
    try {
      for (const server of serverIds) {
        await commands.write(enabled ? "bot_mcp_enable" : "bot_mcp_disable", { bot: id, server });
      }
      for (const skill of skillIds) {
        await commands.write(enabled ? "bot_skill_enable" : "bot_skill_disable", {
          bot: id,
          skill,
        });
      }
    } catch (reason) {
      accepted = false;
      if (gen !== pageGen) return false;
      updateSettings({ manageError: reason });
    }
    if (gen !== pageGen) return accepted;
    const readGen = ++pageReads;
    try {
      const read = await readPage(id);
      if (gen !== pageGen || readGen !== pageReads) return accepted;
      adopt(read, "owner");
      await refreshBots();
    } catch (reason) {
      if (gen === pageGen && accepted) updateSettings({ manageError: reason });
    } finally {
      if (gen === pageGen) updateSettings({ managing: false });
    }
    return accepted;
  }

  // Sends one Bot identity credential write and rereads the Bot page so the
  // badge and config state show what the Space accepted.
  async function writeBotMcpCredential(write: (bot: string) => Promise<unknown>): Promise<boolean> {
    const id = pageBot()?.id;
    if (!id) return false;
    const gen = pageGen;
    updateSettings({ managing: true, manageError: null });
    try {
      await write(id);
    } catch (reason) {
      if (gen !== pageGen) return false;
      updateSettings({ manageError: reason, managing: false });
      return false;
    }
    if (gen !== pageGen) return true;
    const readGen = ++pageReads;
    try {
      const read = await readPage(id);
      if (gen !== pageGen || readGen !== pageReads) return true;
      adopt(read, "owner");
      await refreshBots();
    } catch (reason) {
      if (gen === pageGen) updateSettings({ manageError: reason });
    } finally {
      if (gen === pageGen) updateSettings({ managing: false });
    }
    return true;
  }

  async function setBotMcpCredential(server: string, credential: string): Promise<boolean> {
    return writeBotMcpCredential((bot) =>
      commands.write("bot_mcp_credential_set", { bot, server, credential }),
    );
  }

  async function clearBotMcpCredential(server: string): Promise<boolean> {
    return writeBotMcpCredential((bot) =>
      commands.write("bot_mcp_credential_clear", { bot, server }),
    );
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
    updateBotOutcome,
    updateBotAccess,
    moveBotTo,
    setBotTools,
    setBotMcpCredential,
    clearBotMcpCredential,
    refreshRules,
    addRule,
    removeRules,
    memoryChanged,
    refreshMemories,
    saveMemory,
    removeMemory,
  };
}

export type BotPage = ReturnType<typeof createBotPage>;
