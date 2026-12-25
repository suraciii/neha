import { describe, expect, it, vi } from "vitest";
import {
  type Bot,
  type BotAccess,
  type Computer,
  type MemoryList,
  type Model,
  ProtocolError,
  type Rule,
} from "@/shared/api";
import { botUsageOf } from "@/test/fakeSpace";
import { type BotPageCommands, type BotPageRead, createBotPage } from "./botPage";
import { emptyChatState } from "./store";

const bot: Bot = {
  id: "b1",
  owner: "u1",
  access: { kind: "owner_only" },
  manage_bots: false,
  name: "Ada",
  computer: "c1",
  chat: "chat1",
  created: "2026-01-01T00:00:00.000Z",
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  skills: [],
  mcps: [],
  response_mode: "mentions",
  usage: botUsageOf(),
};

const computer: Computer = {
  id: "c1",
  owner: "u1",
  kind: "hosted",
  online: true,
  working_dir: "/workspace",
  name: "Computer",
  sharing: "exclusive",
  space: true,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: true,
  path_style: "posix",
};

const model: Model = {
  id: "m1",
  provider: "p1",
  name: "Model",
  context_limit: 1000,
  max_output: 100,
  reads_images: false,
  thinks: false,
  tools: true,
  thinking: null,
  thinking_levels: [],
  is_default: true,
};

function memories(note: number): MemoryList {
  return { entries: [], used: { rule: 0, note }, limits: { rule: 100, note: 100 } };
}

function read(id = "b1", note = 0, models: Model[] = [model]): BotPageRead {
  return {
    page: {
      pageBot: { ...bot, id },
      pageComputer: computer,
      computers: [computer],
      models,
      rules: [],
      pageUsers: [],
      pageSkills: [],
      pageMcps: [],
      pagePackages: [],
      pageComputeSupported: false,
    },
    memories: memories(note),
  };
}

function ruleOf(id: string, botId = "b1"): Rule {
  return {
    rule: id,
    bot: botId,
    user: "u1",
    effect: "allow",
    tool: "shell",
    command_prefix: "cargo",
    path_prefix: null,
    screen: false,
    seq: "1",
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

function harness(
  overrides: Partial<BotPageCommands> = {},
  options: { refreshBots?: () => Promise<boolean> } = {},
) {
  const state = emptyChatState();
  const settings: { managing?: boolean; manageError?: unknown } = {};
  const shell: { models?: Model[] } = {};
  const refreshBots = vi.fn(options.refreshBots ?? (async () => true));
  const commands: BotPageCommands = {
    read: vi.fn(async (id: string) => read(id)),
    readMemories: vi.fn(async () => memories(0)),
    readRules: vi.fn(async () => []),
    write: vi.fn(async () => ({})),
    ...overrides,
  };
  const page = createBotPage({
    commands,
    pageBot: () => state.pageBot,
    viewer: () => "u1",
    updateChat: (patch) => {
      Object.assign(state, patch);
    },
    updateSettings: (patch) => {
      Object.assign(settings, patch);
    },
    updateShell: (patch) => {
      Object.assign(shell, patch);
    },
    refreshBots,
  });
  return { page, state, settings, shell, commands, refreshBots };
}

describe("Bot page reads and writes", () => {
  it("adopts one complete opening snapshot and publishes the owner's Models", async () => {
    const { page, state, settings, shell, commands } = harness();

    await page.selectPageBot(bot);

    expect(page.pageBotId()).toBe("b1");
    expect(commands.read).toHaveBeenCalledWith("b1");
    expect(state.pageBot?.name).toBe("Ada");
    expect(state.pageComputer?.id).toBe("c1");
    expect(state.memories.used.note).toBe(0);
    expect(shell.models).toEqual([model]);
    expect(settings).toEqual({ manageError: null, managing: false });
  });

  it("does not replace the shell catalog with a shared Bot's hidden Models", async () => {
    const shared = read("b1", 0, []);
    shared.page.pageBot.owner = "u2";
    const { page, shell } = harness({ read: vi.fn(async () => shared) });

    await page.selectPageBot({ ...bot, owner: "u2" });

    expect(shell.models).toBeUndefined();
  });

  it("drops a successful answer from the opening the User left", async () => {
    const old = deferred<BotPageRead>();
    const commands = {
      read: vi.fn().mockReturnValueOnce(old.promise).mockResolvedValueOnce(read("b2")),
    };
    const { page, state, settings, shell } = harness(commands);

    const opening = page.selectPageBot(bot);
    await page.selectPageBot({ ...bot, id: "b2" });
    old.resolve(read("b1", 1, []));
    await opening;

    expect(page.pageBotId()).toBe("b2");
    expect(state.pageBot?.id).toBe("b2");
    expect(state.memories.used.note).toBe(0);
    expect(shell.models).toEqual([model]);
    expect(settings.manageError).toBeNull();
  });

  it("keeps the newest event refresh when two page reads answer out of order", async () => {
    const older = deferred<BotPageRead>();
    const newer = deferred<BotPageRead>();
    const commands = {
      read: vi
        .fn()
        .mockResolvedValueOnce(read("b1"))
        .mockReturnValueOnce(older.promise)
        .mockReturnValueOnce(newer.promise),
    };
    const { page, state } = harness(commands);
    await page.selectPageBot(bot);

    const firstRefresh = page.reloadPageBot("b1");
    const secondRefresh = page.reloadPageBot("b1");
    newer.resolve(read("b1", 2));
    await secondRefresh;
    older.resolve(read("b1", 1));
    await firstRefresh;

    expect(state.memories.used.note).toBe(2);
  });

  it("keeps a newer rule read when an earlier page snapshot lands after it", async () => {
    const slowPage = deferred<BotPageRead>();
    const newerRules = deferred<Rule[]>();
    const commands = {
      read: vi.fn().mockResolvedValueOnce(read("b1")).mockReturnValueOnce(slowPage.promise),
      readRules: vi.fn(() => newerRules.promise),
    };
    const { page, state } = harness(commands);
    await page.selectPageBot(bot);

    const reloading = page.reloadPageBot("b1");
    const refreshing = page.refreshRules();
    const fresh = ruleOf("r2");
    newerRules.resolve([fresh]);
    await refreshing;
    expect(state.rules).toEqual([fresh]);

    const stale = read("b1", 0, []);
    stale.page.pageBot.name = "Late name";
    stale.page.rules = [ruleOf("r1")];
    slowPage.resolve(stale);
    await reloading;

    // The snapshot still adopts its page fields, but the newer rule read owns
    // the list.
    expect(state.pageBot?.name).toBe("Late name");
    expect(state.rules).toEqual([fresh]);
  });

  it("keeps a newer page snapshot's rules when an earlier rule read lands after it", async () => {
    const earlierRules = deferred<Rule[]>();
    const fresh = ruleOf("r2");
    const next = read("b1", 0, []);
    next.page.pageBot.name = "Fresh name";
    next.page.rules = [fresh];
    const commands = {
      read: vi.fn().mockResolvedValueOnce(read("b1")).mockResolvedValueOnce(next),
      readRules: vi.fn(() => earlierRules.promise),
    };
    const { page, state } = harness(commands);
    await page.selectPageBot(bot);

    // The rule read started first; the full-page read started later, so the
    // newer request owns the rules even though the earlier answer lands last.
    const refreshing = page.refreshRules();
    await page.reloadPageBot("b1");
    expect(state.rules).toEqual([fresh]);

    earlierRules.resolve([ruleOf("r1")]);
    await refreshing;

    expect(state.pageBot?.name).toBe("Fresh name");
    expect(state.rules).toEqual([fresh]);
  });

  it("reports an acknowledged write whose post-write read belongs to an older opening", async () => {
    const written = deferred<unknown>();
    const oldRead = deferred<BotPageRead>();
    const commands = {
      read: vi
        .fn()
        .mockResolvedValueOnce(read("b1"))
        .mockReturnValueOnce(oldRead.promise)
        .mockResolvedValueOnce(read("b2")),
      write: vi.fn(() => written.promise),
    };
    const { page, state, refreshBots } = harness(commands);
    await page.selectPageBot(bot);

    const updating = page.updateBot({ name: "New name" });
    written.resolve({});
    await Promise.resolve();
    expect(commands.read).toHaveBeenCalledTimes(2);
    await page.selectPageBot({ ...bot, id: "b2" });
    oldRead.resolve(read("b1", 2));
    await expect(updating).resolves.toBe(true);

    expect(state.pageBot?.id).toBe("b2");
    expect(state.memories.used.note).toBe(0);
    expect(refreshBots).not.toHaveBeenCalled();
  });

  it("reports an accepted write when an event refresh overtakes its own read", async () => {
    const written = deferred<unknown>();
    const ownRead = deferred<BotPageRead>();
    const eventRead = deferred<BotPageRead>();
    const commands = {
      read: vi
        .fn()
        .mockResolvedValueOnce(read("b1"))
        .mockReturnValueOnce(ownRead.promise)
        .mockReturnValueOnce(eventRead.promise),
      write: vi.fn(() => written.promise),
    };
    const { page, state } = harness(commands);
    await page.selectPageBot(bot);

    const updating = page.updateBot({ name: "New name" });
    written.resolve({});
    await Promise.resolve();
    const refreshing = page.reloadPageBot("b1");
    const latest = read("b1", 2);
    latest.page.pageBot.name = "Event name";
    eventRead.resolve(latest);
    await refreshing;
    const stale = read("b1", 1);
    stale.page.pageBot.name = "Stale name";
    ownRead.resolve(stale);

    await expect(updating).resolves.toBe(true);
    expect(state.pageBot?.name).toBe("Event name");
    expect(state.memories.used.note).toBe(2);
  });

  it("keeps the newer memory answer when an event read overtakes the opening read", async () => {
    const opening = deferred<BotPageRead>();
    const event = deferred<MemoryList>();
    const commands = {
      read: vi.fn(() => opening.promise),
      readMemories: vi.fn(() => event.promise),
    };
    const { page, state } = harness(commands);

    const selecting = page.selectPageBot(bot);
    await Promise.resolve();
    expect(page.pageBotId()).toBe("b1");
    const refreshing = page.refreshMemories();
    event.resolve(memories(2));
    await refreshing;
    expect(state.memories.used.note).toBe(2);
    opening.resolve(read("b1", 1));
    await selecting;

    expect(state.memories.used.note).toBe(2);
  });

  it("reads memory once more when a change lands during a refresh", async () => {
    const first = deferred<MemoryList>();
    const commands = {
      readMemories: vi.fn().mockReturnValueOnce(first.promise).mockResolvedValueOnce(memories(3)),
    };
    const { page, state } = harness(commands);
    await page.selectPageBot(bot);

    const refreshing = page.refreshMemories();
    page.memoryChanged("another-bot");
    expect(commands.readMemories).toHaveBeenCalledTimes(1);
    page.memoryChanged("b1");
    first.resolve(memories(2));
    await refreshing;

    expect(commands.readMemories).toHaveBeenCalledTimes(2);
    expect(state.memories.used.note).toBe(3);
  });

  it("reads an accepted Bot change back and refreshes the roster", async () => {
    const next = read("b1", 4, [{ ...model, id: "m2" }]);
    next.page.pageBot.name = "New name";
    const commands = {
      read: vi.fn().mockResolvedValueOnce(read("b1")).mockResolvedValueOnce(next),
    };
    const { page, state, shell, refreshBots } = harness(commands);
    await page.selectPageBot(bot);

    await expect(page.updateBot({ name: "New name" })).resolves.toBe(true);

    expect(commands.read).toHaveBeenCalledTimes(2);
    expect(state.pageBot?.name).toBe("New name");
    expect(shell.models?.map((known) => known.id)).toEqual(["m2"]);
    expect(refreshBots).toHaveBeenCalledOnce();
  });

  it("keeps a sharing answer's Models out of the shell catalog", async () => {
    const access: BotAccess = { kind: "everyone" };
    const next = read("b1", 0, [{ ...model, id: "m2" }]);
    next.page.pageBot = { ...next.page.pageBot, access };
    const commands = {
      read: vi.fn().mockResolvedValueOnce(read("b1")).mockResolvedValueOnce(next),
    };
    const { page, state, settings, shell, refreshBots } = harness(commands);
    await page.selectPageBot(bot);

    await expect(page.updateBotAccess(access)).resolves.toEqual({ ok: true });

    expect(state.pageBot?.access).toEqual(access);
    expect(settings).toEqual({ manageError: null, managing: false });
    expect(shell.models?.map((known) => known.id)).toEqual(["m1"]);
    expect(refreshBots).toHaveBeenCalledOnce();
  });

  it.each([undefined, { surfaceError: false }])(
    "keeps a refused access write in its outcome, not the page error (%#)",
    async (options) => {
      const refused = new ProtocolError("forbidden", "only the owner changes sharing");
      const commands = { write: vi.fn(async () => Promise.reject(refused)) };
      const { page, state, settings, refreshBots } = harness(commands);
      await page.selectPageBot(bot);

      await expect(page.updateBotAccess({ kind: "everyone" }, options)).resolves.toEqual({
        ok: false,
        error: refused,
      });

      expect(state.pageBot?.access).toEqual({ kind: "owner_only" });
      expect(settings).toEqual({ manageError: null, managing: false });
      expect(refreshBots).not.toHaveBeenCalled();
    },
  );

  it("reports an accepted access write when an event refresh overtakes its read", async () => {
    const written = deferred<unknown>();
    const ownRead = deferred<BotPageRead>();
    const eventRead = deferred<BotPageRead>();
    const commands = {
      read: vi
        .fn()
        .mockResolvedValueOnce(read("b1"))
        .mockReturnValueOnce(ownRead.promise)
        .mockReturnValueOnce(eventRead.promise),
      write: vi.fn(() => written.promise),
    };
    const { page, state, settings, shell, refreshBots } = harness(commands);
    await page.selectPageBot(bot);
    const access: BotAccess = { kind: "named", users: ["u2"] };

    const saving = page.updateBotAccess(access);
    written.resolve({});
    await Promise.resolve();
    expect(commands.read).toHaveBeenCalledTimes(2);

    // An event's read starts after the save's own read and owns the page.
    const refreshing = page.reloadPageBot("b1");
    const event = read("b1", 2);
    event.page.pageBot = { ...event.page.pageBot, access, name: "Event name" };
    eventRead.resolve(event);
    await refreshing;

    const stale = read("b1", 1, [{ ...model, id: "m2" }]);
    stale.page.pageBot = { ...stale.page.pageBot, access, name: "Stale name" };
    ownRead.resolve(stale);

    await expect(saving).resolves.toEqual({ ok: true });
    expect(state.pageBot?.name).toBe("Event name");
    expect(state.pageBot?.access).toEqual(access);
    expect(shell.models?.map((known) => known.id)).toEqual(["m1"]);
    expect(settings).toEqual({ manageError: null, managing: false });
    expect(refreshBots).toHaveBeenCalledOnce();
  });

  it("reports an accepted access write when its post-write read fails", async () => {
    const failure = new Error("the Bot page could not be read");
    const commands = {
      read: vi.fn().mockResolvedValueOnce(read("b1")).mockRejectedValueOnce(failure),
    };
    const { page, state, settings, refreshBots } = harness(commands);
    await page.selectPageBot(bot);
    const access: BotAccess = { kind: "everyone" };

    await expect(page.updateBotAccess(access)).resolves.toEqual({ ok: true });

    // The failed read keeps the page on what it showed and says why the range
    // may still look old; the accepted write is not a refusal.
    expect(state.pageBot?.access).toEqual({ kind: "owner_only" });
    expect(settings).toEqual({ manageError: failure, managing: false });
    expect(refreshBots).toHaveBeenCalledOnce();
  });

  it("reports an accepted access write when refreshing the roster fails", async () => {
    const failure = new Error("the roster could not be read");
    const access: BotAccess = { kind: "everyone" };
    const next = read("b1");
    next.page.pageBot = { ...next.page.pageBot, access };
    const commands = {
      read: vi.fn().mockResolvedValueOnce(read("b1")).mockResolvedValueOnce(next),
    };
    const { page, state, settings, refreshBots } = harness(commands, {
      refreshBots: async () => {
        throw failure;
      },
    });
    await page.selectPageBot(bot);

    await expect(page.updateBotAccess(access)).resolves.toEqual({ ok: true });

    // The accepted save still updates the page; only the roster read's note
    // remains for the owner.
    expect(state.pageBot?.access).toEqual(access);
    expect(settings).toEqual({ manageError: failure, managing: false });
    expect(refreshBots).toHaveBeenCalledOnce();
  });

  it("leaves the next Bot's busy state alone when an access write's old read lands", async () => {
    const written = deferred<unknown>();
    const oldRead = deferred<BotPageRead>();
    const opening = deferred<BotPageRead>();
    const commands = {
      read: vi
        .fn()
        .mockResolvedValueOnce(read("b1"))
        .mockReturnValueOnce(oldRead.promise)
        .mockReturnValueOnce(opening.promise),
      write: vi.fn(() => written.promise),
    };
    const { page, state, settings, refreshBots } = harness(commands);
    await page.selectPageBot(bot);

    const saving = page.updateBotAccess({ kind: "everyone" });
    written.resolve({});
    await Promise.resolve();
    expect(commands.read).toHaveBeenCalledTimes(2);

    const next = page.selectPageBot({ ...bot, id: "b2" });
    await Promise.resolve();
    expect(settings.managing).toBe(true);
    const stale = read("b1", 2);
    stale.page.pageBot = {
      ...stale.page.pageBot,
      access: { kind: "everyone" },
      name: "Stale name",
    };
    oldRead.resolve(stale);
    await expect(saving).resolves.toEqual({ ok: true });

    // The old answer belongs to the page the User left; the new Bot keeps its
    // own busy state until its opening read lands.
    expect(page.pageBotId()).toBe("b2");
    expect(state.pageBot).toBeNull();
    expect(settings.managing).toBe(true);
    expect(refreshBots).not.toHaveBeenCalled();

    opening.resolve(read("b2"));
    await next;
    expect(state.pageBot?.id).toBe("b2");
    expect(settings.managing).toBe(false);
  });

  it("keeps the current snapshot and reports a refused write", async () => {
    const refused = new Error("refused");
    const commands = { write: vi.fn(async () => Promise.reject(refused)) };
    const { page, state, settings, refreshBots } = harness(commands);
    await page.selectPageBot(bot);

    await expect(page.updateBot({ name: "New name" })).resolves.toBe(false);

    expect(state.pageBot?.name).toBe("Ada");
    expect(settings).toEqual({ managing: false, manageError: refused });
    expect(refreshBots).not.toHaveBeenCalled();
  });

  it("keeps a field-owned refusal out of the pane banner", async () => {
    const refused = new ProtocolError("invalid_argument", "a Bot needs a valid name");
    const commands = { write: vi.fn(async () => Promise.reject(refused)) };
    const { page, settings } = harness(commands);
    await page.selectPageBot(bot);

    await expect(page.updateBotOutcome({ name: "Nova" }, { surfaceError: false })).resolves.toEqual(
      { ok: false, error: refused },
    );

    expect(settings).toEqual({ managing: false, manageError: null });
  });

  it("does not read memory back after its removal lands on a closed page", async () => {
    const written = deferred<unknown>();
    const commands = {
      write: vi.fn(() => written.promise),
      readMemories: vi.fn(async () => memories(0)),
    };
    const { page, state } = harness(commands);
    await page.selectPageBot(bot);

    const removing = page.removeMemory("memory1");
    page.closeBotPage();
    written.resolve({});
    await removing;

    expect(commands.readMemories).not.toHaveBeenCalled();
    expect(state.memories.entries).toEqual([]);
    expect(page.pageBotId()).toBeNull();
  });

  it("removes a rule with only its id and rereads that Bot's rules", async () => {
    const remaining: Rule = {
      rule: "r2",
      bot: "b1",
      user: "u1",
      effect: "allow",
      tool: "shell",
      command_prefix: "cargo",
      path_prefix: null,
      screen: false,
      seq: "2",
    };
    const commands = {
      write: vi.fn(async () => ({})),
      readRules: vi.fn(async () => [remaining]),
    };
    const { page, state, settings } = harness(commands);
    await page.selectPageBot(bot);

    await expect(page.removeRules(["r1"])).resolves.toBe(true);

    expect(commands.write).toHaveBeenCalledWith("rule_remove", { rule: "r1" });
    expect(commands.readRules).toHaveBeenCalledWith("b1");
    expect(state.rules).toEqual([remaining]);
    expect(settings.managing).toBe(false);
  });

  it("removes a rule family in order and rereads the Bot's rules once", async () => {
    const remaining: Rule = {
      rule: "r3",
      bot: "b1",
      user: "u1",
      effect: "allow",
      tool: "shell",
      command_prefix: "cargo",
      path_prefix: null,
      screen: false,
      seq: "3",
    };
    const commands = {
      write: vi.fn(async () => ({})),
      readRules: vi.fn(async () => [remaining]),
    };
    const { page, state, settings } = harness(commands);
    await page.selectPageBot(bot);

    await expect(page.removeRules(["r1", "r2", "r3"])).resolves.toBe(true);

    expect(commands.write.mock.calls).toEqual([
      ["rule_remove", { rule: "r1" }],
      ["rule_remove", { rule: "r2" }],
      ["rule_remove", { rule: "r3" }],
    ]);
    expect(commands.readRules).toHaveBeenCalledTimes(1);
    expect(commands.readRules).toHaveBeenCalledWith("b1");
    expect(state.rules).toEqual([remaining]);
    expect(settings.managing).toBe(false);
  });

  it("still rereads the rules after one removal fails and reports the failure", async () => {
    const commands = {
      write: vi.fn(async (_name: unknown, args: unknown) => {
        if ((args as { rule: string }).rule === "r2") throw new Error("rule already gone");
        return {};
      }),
      readRules: vi.fn(async () => []),
    };
    const { page, state, settings } = harness(commands);
    await page.selectPageBot(bot);

    await expect(page.removeRules(["r1", "r2", "r3"])).resolves.toBe(false);

    expect(commands.write).toHaveBeenCalledTimes(3);
    expect(commands.readRules).toHaveBeenCalledTimes(1);
    expect(state.rules).toEqual([]);
    expect(settings.managing).toBe(false);
    expect(settings.manageError).toBeTruthy();
  });

  it("does not reread the rules between the removals of a batch", async () => {
    const remaining: Rule = {
      rule: "r3",
      bot: "b1",
      user: "u1",
      effect: "allow",
      tool: "shell",
      command_prefix: "cargo",
      path_prefix: null,
      screen: false,
      seq: "3",
    };
    const during: { rules: string[]; managing: boolean | undefined }[] = [];
    let page!: ReturnType<typeof createBotPage>;
    let h!: ReturnType<typeof harness>;
    const commands = {
      write: vi.fn(async (name: unknown) => {
        if (name === "rule_remove") {
          // Every removal raises neha.rule.removed, which reaches the page.
          void page.refreshRules();
          await Promise.resolve();
          during.push({
            rules: h.state.rules.map((rule) => rule.rule),
            managing: h.settings.managing,
          });
        }
        return {};
      }),
      readRules: vi.fn(async () => [remaining]),
    };
    h = harness(commands);
    page = h.page;
    await page.selectPageBot(bot);

    await expect(page.removeRules(["r1", "r2", "r3"])).resolves.toBe(true);

    expect(during).toEqual([
      { rules: [], managing: true },
      { rules: [], managing: true },
      { rules: [], managing: true },
    ]);
    expect(commands.write.mock.calls).toEqual([
      ["rule_remove", { rule: "r1" }],
      ["rule_remove", { rule: "r2" }],
      ["rule_remove", { rule: "r3" }],
    ]);
    expect(commands.readRules).toHaveBeenCalledTimes(1);
    expect(h.state.rules).toEqual([remaining]);
    expect(h.settings.managing).toBe(false);
  });

  it("drops a slow earlier rules read that lands after the batch read", async () => {
    const slow = deferred<Rule[]>();
    const latest: Rule = {
      rule: "r2",
      bot: "b1",
      user: "u1",
      effect: "allow",
      tool: "shell",
      command_prefix: "cargo",
      path_prefix: null,
      screen: false,
      seq: "2",
    };
    const stale: Rule = { ...latest, rule: "r1", seq: "1" };
    const commands = {
      write: vi.fn(async () => ({})),
      readRules: vi.fn().mockReturnValueOnce(slow.promise).mockResolvedValueOnce([latest]),
    };
    const { page, state } = harness(commands);
    await page.selectPageBot(bot);

    const early = page.refreshRules();
    await expect(page.removeRules(["r1"])).resolves.toBe(true);
    expect(state.rules).toEqual([latest]);
    slow.resolve([stale]);
    await early;

    expect(state.rules).toEqual([latest]);
  });

  it("reads another Bot's rules while an earlier Bot's removal batch is still running", async () => {
    const removal = deferred<unknown>();
    const b2Rule = ruleOf("r2", "b2");
    const b1Rule = ruleOf("r1", "b1");
    const commands = {
      read: vi.fn(async (id: string) => read(id)),
      write: vi.fn((name: unknown) =>
        name === "rule_remove" ? removal.promise : Promise.resolve({}),
      ),
      readRules: vi.fn(async (id: string) => (id === "b2" ? [b2Rule] : [b1Rule])),
    };
    const { page, state, settings } = harness(commands);
    await page.selectPageBot(bot);

    const removing = page.removeRules(["r1"]);
    // The batch's own event read is suppressed and shows nothing half-removed.
    await page.refreshRules();
    expect(commands.readRules).not.toHaveBeenCalled();

    await page.selectPageBot({ ...bot, id: "b2" });
    await page.refreshRules();
    expect(commands.readRules).toHaveBeenCalledTimes(1);
    expect(commands.readRules).toHaveBeenCalledWith("b2");
    expect(state.rules).toEqual([b2Rule]);

    removal.resolve({});
    await expect(removing).resolves.toBe(false);

    expect(state.pageBot?.id).toBe("b2");
    expect(state.rules).toEqual([b2Rule]);
    expect(settings.managing).toBe(false);
  });

  it("keeps suppressing one Bot's rule events until its last removal batch ends", async () => {
    const firstRemoval = deferred<unknown>();
    const secondRemoval = deferred<unknown>();
    const commands = {
      write: vi
        .fn()
        .mockReturnValueOnce(firstRemoval.promise)
        .mockReturnValueOnce(secondRemoval.promise),
      readRules: vi.fn(async () => []),
    };
    const { page } = harness(commands);
    await page.selectPageBot(bot);

    const first = page.removeRules(["r1"]);
    const second = page.removeRules(["r2"]);
    firstRemoval.resolve({});
    await expect(first).resolves.toBe(true);
    expect(commands.readRules).toHaveBeenCalledTimes(1);

    // The second batch still holds the suppression.
    await page.refreshRules();
    expect(commands.readRules).toHaveBeenCalledTimes(1);

    secondRemoval.resolve({});
    await expect(second).resolves.toBe(true);
    expect(commands.readRules).toHaveBeenCalledTimes(2);

    await page.refreshRules();
    expect(commands.readRules).toHaveBeenCalledTimes(3);
  });

  it("drops the post-write rules read when a rule event's read lands first", async () => {
    const written = deferred<unknown>();
    const writeRead = deferred<Rule[]>();
    const eventRead = deferred<Rule[]>();
    const latest: Rule = {
      rule: "r2",
      bot: "b1",
      user: "u1",
      effect: "allow",
      tool: "shell",
      command_prefix: "cargo",
      path_prefix: null,
      screen: false,
      seq: "2",
    };
    const stale: Rule = { ...latest, rule: "r1", seq: "1" };
    const commands = {
      write: vi.fn(() => written.promise),
      readRules: vi
        .fn()
        .mockReturnValueOnce(writeRead.promise)
        .mockReturnValueOnce(eventRead.promise),
    };
    const { page, state, settings } = harness(commands);
    await page.selectPageBot(bot);

    const adding = page.addRule({
      effect: "allow",
      tool: "shell",
      command_prefix: "git",
      path_prefix: null,
      computer: "c1",
    });
    written.resolve({});
    await Promise.resolve();
    const refreshing = page.refreshRules();
    eventRead.resolve([latest]);
    await refreshing;
    expect(state.rules).toEqual([latest]);
    writeRead.resolve([stale]);
    await expect(adding).resolves.toBe(true);

    expect(state.rules).toEqual([latest]);
    expect(settings.managing).toBe(false);
  });

  it("passes the Computer a new rule names to rule_add", async () => {
    const commands = {
      write: vi.fn(async () => ({})),
      readRules: vi.fn(async () => []),
    };
    const { page } = harness(commands);
    await page.selectPageBot(bot);

    await expect(
      page.addRule({
        effect: "allow",
        tool: "write_file",
        command_prefix: null,
        path_prefix: "/data",
        computer: "c2",
      }),
    ).resolves.toBe(true);

    expect(commands.write).toHaveBeenCalledWith("rule_add", {
      bot: "b1",
      effect: "allow",
      tool: "write_file",
      command_prefix: null,
      path_prefix: "/data",
      computer: "c2",
    });
    expect(commands.readRules).toHaveBeenCalledWith("b1");
  });

  it("reports a refused rule write so the form can keep the draft", async () => {
    const commands = {
      write: vi.fn(async () => {
        throw new Error("the Bot may not act on that Computer");
      }),
      readRules: vi.fn(async () => []),
    };
    const { page, settings } = harness(commands);
    await page.selectPageBot(bot);

    await expect(
      page.addRule({
        effect: "allow",
        tool: "write_file",
        command_prefix: null,
        path_prefix: "/data",
        computer: "c2",
      }),
    ).resolves.toBe(false);

    expect(commands.readRules).not.toHaveBeenCalled();
    expect(settings.manageError).toBeTruthy();
    expect(settings.managing).toBe(false);
  });

  it("keeps an accepted rule write when the list refresh fails", async () => {
    const commands = {
      write: vi.fn(async () => ({})),
      readRules: vi.fn(async () => {
        throw new Error("the rule list could not be read");
      }),
    };
    const { page, settings } = harness(commands);
    await page.selectPageBot(bot);

    await expect(
      page.addRule({
        effect: "allow",
        tool: "write_file",
        command_prefix: null,
        path_prefix: "/data",
        computer: "c1",
      }),
    ).resolves.toBe(true);

    // The write landed; the failed refresh says why the rows may be behind.
    expect(settings.manageError).toBeTruthy();
    expect(settings.managing).toBe(false);
  });

  it("leaves another Bot's busy state alone when an old rule refresh fails", async () => {
    const written = deferred<unknown>();
    const refreshedRules = deferred<Rule[]>();
    const opening = deferred<BotPageRead>();
    const commands = {
      read: vi.fn().mockResolvedValueOnce(read("b1")).mockReturnValueOnce(opening.promise),
      write: vi.fn(() => written.promise),
      readRules: vi.fn(() => refreshedRules.promise),
    };
    const { page, settings } = harness(commands);
    await page.selectPageBot(bot);

    const adding = page.addRule({
      effect: "allow",
      tool: "shell",
      command_prefix: "git",
      path_prefix: null,
      computer: "c1",
    });
    written.resolve({});
    await Promise.resolve();

    // Another Bot opens while the first Bot's rule refresh is still on its way.
    const next = page.selectPageBot({ ...bot, id: "b2" });
    await Promise.resolve();
    expect(settings.managing).toBe(true);

    refreshedRules.reject(new Error("the rule list could not be read"));
    await expect(adding).resolves.toBe(false);
    // The failure belongs to the page that left; the open page is still busy.
    expect(settings.managing).toBe(true);

    opening.resolve(read("b2"));
    await next;
    expect(settings.managing).toBe(false);
  });

  it("toggles Bot MCP and Skill bindings together and ignores stale rereads", async () => {
    const writes: Array<{ name: string; args: unknown }> = [];
    const reread = deferred<BotPageRead>();
    const fresher = deferred<BotPageRead>();
    let readCount = 0;
    const commands: Partial<BotPageCommands> = {
      read: vi.fn((id) => {
        readCount += 1;
        if (readCount === 1) return Promise.resolve(read(id));
        if (readCount === 2) return reread.promise;
        return fresher.promise;
      }),
      write: vi.fn(async (name, args) => {
        writes.push({ name, args });
        return {};
      }),
    };
    const { page, state, settings } = harness(commands);
    await page.selectPageBot(bot);

    const toggling = page.setBotTools(["s1"], ["k1"], true);
    await Promise.resolve();
    await Promise.resolve();
    expect(writes).toEqual([
      { name: "bot_mcp_enable", args: { bot: "b1", server: "s1" } },
      { name: "bot_skill_enable", args: { bot: "b1", skill: "k1" } },
    ]);

    // A newer event-driven reload starts while setBotTools's own reread is still in flight.
    const reload = page.reloadPageBot("b1");
    fresher.resolve({
      ...read("b1"),
      page: { ...read("b1").page, pageBot: { ...bot, mcps: ["s1"], skills: ["k1"] } },
    });
    await reload;
    // The older reread from setBotTools resolves late and must not overwrite the fresher state.
    reread.resolve({
      ...read("b1"),
      page: { ...read("b1").page, pageBot: { ...bot, mcps: [], skills: [] } },
    });
    await expect(toggling).resolves.toBe(true);
    expect(state.pageBot?.mcps).toEqual(["s1"]);
    expect(state.pageBot?.skills).toEqual(["k1"]);
    expect(settings.managing).toBe(false);
  });
});
