import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, Group, GroupApproval, QuestionView } from "@/shared/api";
import { type BotActionsDeps, createBotActions } from "./botActions";
import { createComputerInventory } from "./computerInventory";
import { createGroupRuntime, type GroupDeps } from "./groupRuntime";
import { createRefreshDebounce } from "./refreshDebounce";
import { type ChatState, emptyChatState } from "./store";
import { createVaultRuntime } from "./vaultRuntime";

function group(name: string): Group {
  return {
    id: "g1",
    owner: "u1",
    name,
    created: "2026-01-01T00:00:00.000Z",
    members: [],
    status: "idle",
    active_runs: [],
  } as Group;
}

function bot(name: string): Bot {
  return {
    id: "b1",
    owner: "u1",
    name,
    primary: false,
    picture: null,
    computer: "c1",
    viewer_chat: "h1",
  } as unknown as Bot;
}

function groupRuntime(
  command: (name: string, args?: unknown) => Promise<unknown>,
  chat: ChatState = { ...emptyChatState() },
  overrides: Partial<GroupDeps> = {},
) {
  return createGroupRuntime({
    commands: { command } as unknown as Commands,
    chat,
    setChatState: ((update: (draft: ChatState) => void) => update(chat)) as never,
    updateChat: (patch) => {
      Object.assign(chat, patch);
    },
    updateShell: vi.fn(),
    accountId: () => "u1",
    chatOf: () => undefined,
    seedGroups: vi.fn(),
    backToList: vi.fn(),
    retireActiveChat: vi.fn(),
    selectGroup: vi.fn(),
    forgetGroup: vi.fn(),
    noteRun: vi.fn(),
    acceptedUsage: () => null,
    setGroupActivities: () => undefined,
    applyApprovalEvents: vi.fn(),
    readQuestions: vi.fn(async () => null),
    adoptQuestions: vi.fn(),
    isGroupConversation: () => false,
    queueAttentionRefresh: vi.fn(),
    ...overrides,
  });
}

function botActions(
  command: (name: string, args?: unknown) => Promise<unknown>,
  chat: ChatState = { ...emptyChatState() },
) {
  const deps: BotActionsDeps = {
    commands: { command } as unknown as Commands,
    epochs: { run: () => 1 } as never,
    chat,
    setChatState: ((update: (draft: ChatState) => void) => update(chat)) as never,
    updateChat: (patch) => {
      Object.assign(chat, patch);
    },
    updateShell: vi.fn(),
    accountId: () => "u1",
    providers: () => [],
    bumpBotsGeneration: vi.fn(),
    publishChatList: () => undefined,
    closeBotPage: vi.fn(),
    restoreActiveBot: vi.fn(async () => {}),
    seedChats: vi.fn(),
    setView: vi.fn(),
    remember: vi.fn(),
    selectChat: vi.fn(async () => {}),
    isMobile: () => false,
    view: () => "chats",
    settingsOpen: () => false,
    searchOpen: () => false,
    pageBotId: () => null,
    updateBot: vi.fn(async () => true),
    reloadPageBot: vi.fn(async () => {}),
    refreshGroups: vi.fn(async () => {}),
    setPageEvents: vi.fn(),
    setBoardEvents: vi.fn(),
    backToList: vi.fn(),
    openBotChat: vi.fn(async () => {}),
    retireActiveChat: vi.fn(),
    setScreenOpen: vi.fn(),
  };
  return createBotActions(deps);
}

function vaultRuntime(
  command: (name: string, args?: unknown) => Promise<unknown>,
  chat: ChatState = { ...emptyChatState() },
) {
  return createVaultRuntime({
    commands: { command } as unknown as Commands,
    epochs: { run: () => 1 } as never,
    chat,
    setChatState: ((update: (draft: ChatState) => void) => update(chat)) as never,
    updateChat: vi.fn(),
    updateShell: vi.fn(),
    updateSettings: vi.fn(),
    adoptEntries: vi.fn(),
    chatOf: () => undefined,
    isSettled: () => false,
    isFollowing: () => false,
    holdChatRun: vi.fn(),
    resumeRun: vi.fn(),
  });
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("the list refresh coalescing window", () => {
  it("runs one read after the window closes and shares its answer", async () => {
    const read = vi.fn(async () => "ok");
    const refresh = createRefreshDebounce(read, () => "cancelled");

    const first = refresh.schedule();
    const second = refresh.schedule();
    expect(read).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(49);
    expect(read).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    await expect(Promise.all([first, second])).resolves.toEqual(["ok", "ok"]);
    expect(read).toHaveBeenCalledTimes(1);
  });

  it("drops a pending window on reset", async () => {
    const read = vi.fn(async () => "ok");
    const refresh = createRefreshDebounce(read, () => "cancelled");

    const pending = refresh.schedule();
    refresh.reset();
    await expect(pending).resolves.toBe("cancelled");

    await vi.advanceTimersByTimeAsync(100);
    expect(read).not.toHaveBeenCalled();
  });
});

describe("coalesced list refreshes", () => {
  it("sends one group_list for a burst of Group refreshes", async () => {
    const command = vi.fn(async () => []);
    const groups = groupRuntime(command);

    const reads = [
      groups.refreshGroups({ coalesce: true }),
      groups.refreshGroups({ coalesce: true }),
      groups.refreshGroups({ coalesce: true }),
    ];
    expect(command).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(50);
    await Promise.all(reads);
    expect(command).toHaveBeenCalledTimes(1);
    expect(command).toHaveBeenCalledWith("group_list");
  });

  it("keeps a newer Group answer when an older one lands later", async () => {
    const resolvers: ((value: Group[]) => void)[] = [];
    const command = vi.fn(
      () =>
        new Promise<Group[]>((resolve) => {
          resolvers.push(resolve);
        }),
    );
    const chat: ChatState = { ...emptyChatState() };
    const groups = groupRuntime(command, chat);

    const older = groups.refreshGroups();
    const newer = groups.refreshGroups();
    expect(command).toHaveBeenCalledTimes(2);
    resolvers[1]?.([group("New")]);
    await newer;
    resolvers[0]?.([group("Old")]);
    await older;

    expect(chat.groups.map((known) => known.name)).toEqual(["New"]);
  });

  it("drops a coalesced Group read that was in flight across reset", async () => {
    const resolvers: ((value: Group[]) => void)[] = [];
    const command = vi.fn(
      () =>
        new Promise<Group[]>((resolve) => {
          resolvers.push(resolve);
        }),
    );
    const chat: ChatState = { ...emptyChatState() };
    const groups = groupRuntime(command, chat);

    const stale = groups.refreshGroups({ coalesce: true });
    await vi.advanceTimersByTimeAsync(50);
    expect(command).toHaveBeenCalledTimes(1);
    groups.reset();
    resolvers[0]?.([group("Old")]);
    await stale;
    expect(chat.groups).toEqual([]);

    const fresh = groups.refreshGroups();
    resolvers[1]?.([group("New")]);
    await fresh;
    expect(chat.groups.map((known) => known.name)).toEqual(["New"]);
  });

  it("retires approval and Question reads that were in flight across reset", async () => {
    const approvalResolvers: ((cards: GroupApproval[]) => void)[] = [];
    const questionResolvers: ((questions: QuestionView[] | null) => void)[] = [];
    const command = vi.fn((name: string) => {
      if (name === "approval_list") {
        return new Promise<GroupApproval[]>((resolve) => approvalResolvers.push(resolve));
      }
      throw new Error(`unexpected command ${name}`);
    });
    const readQuestions = vi.fn(
      () =>
        new Promise<QuestionView[] | null>((resolve) => {
          questionResolvers.push(resolve);
        }),
    );
    const adoptQuestions = vi.fn();
    const chat: ChatState = { ...emptyChatState(), groups: [group("Team")] };
    const runtime = groupRuntime(command, chat, { readQuestions, adoptQuestions });
    const card = (approval: string): GroupApproval =>
      ({
        approval,
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        cautions: [],
        waiting_on: "u1",
        decided: null,
        can_answer: false,
      }) as GroupApproval;
    const question = (id: string): QuestionView => ({ question: id }) as QuestionView;

    const staleApprovals = runtime.refreshGroupApprovals("g1");
    const staleQuestions = runtime.refreshGroupQuestions("g1");
    runtime.reset();
    const freshApprovals = runtime.refreshGroupApprovals("g1");
    const freshQuestions = runtime.refreshGroupQuestions("g1");
    expect(approvalResolvers).toHaveLength(2);
    expect(questionResolvers).toHaveLength(2);

    approvalResolvers[1]?.([card("fresh")]);
    questionResolvers[1]?.([question("fresh")]);
    await Promise.all([freshApprovals, freshQuestions]);
    approvalResolvers[0]?.([card("stale")]);
    questionResolvers[0]?.([question("stale")]);
    await Promise.all([staleApprovals, staleQuestions]);

    expect(chat.groupApprovals.g1?.map((known) => known.approval)).toEqual(["fresh"]);
    expect(adoptQuestions).toHaveBeenCalledTimes(1);
    expect(adoptQuestions).toHaveBeenCalledWith([question("fresh")]);
  });

  it("sends one Bot and Chat list read for a burst of roster refreshes", async () => {
    const command = vi.fn(async (_name: string) => []);
    const bots = botActions(command);

    const reads = [
      bots.refreshBots({ coalesce: true }),
      bots.refreshBots({ coalesce: true }),
      bots.refreshBots({ coalesce: true }),
    ];
    expect(command).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(50);
    await expect(Promise.all(reads)).resolves.toEqual([true, true, true]);
    expect(command.mock.calls.map(([name]) => name).sort()).toEqual(["bot_list", "chat_list"]);
  });

  it("keeps a newer Bot roster answer when an older one lands later", async () => {
    const pending = new Map<string, ((value: unknown) => void)[]>();
    const command = vi.fn(
      (name: string) =>
        new Promise<unknown>((resolve) => {
          const waiting = pending.get(name) ?? [];
          waiting.push(resolve);
          pending.set(name, waiting);
        }),
    );
    const release = (name: string, value: unknown) => {
      // Resolve the newest read's answer first, then the older read's.
      pending.get(name)?.pop()?.(value);
    };
    const chat: ChatState = { ...emptyChatState() };
    const bots = botActions(command, chat);

    const older = bots.refreshBots();
    const newer = bots.refreshBots();
    release("bot_list", [bot("New")]);
    release("chat_list", []);
    await expect(newer).resolves.toBe(true);
    release("bot_list", [bot("Old")]);
    release("chat_list", []);
    await expect(older).resolves.toBe(false);

    expect(chat.bots.map((known) => known.name)).toEqual(["New"]);
  });

  it("sends one Vault read for a burst and drops a pending read on reset", async () => {
    const command = vi.fn(async () => ({ entries: [], requests: [] }));
    const runtime = vaultRuntime(command);

    const reads = [
      runtime.refreshVault({ coalesce: true }),
      runtime.refreshVault({ coalesce: true }),
      runtime.refreshVault({ coalesce: true }),
    ];
    expect(command).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(50);
    await expect(Promise.all(reads)).resolves.toEqual(["ready", "ready", "ready"]);
    expect(command).toHaveBeenCalledTimes(1);

    const dropped = runtime.refreshVault({ coalesce: true });
    runtime.reset();
    await expect(dropped).resolves.toBe("superseded");
    await vi.advanceTimersByTimeAsync(50);
    expect(command).toHaveBeenCalledTimes(1);
  });

  it("sends one Computer list read for a burst of inventory refreshes", async () => {
    const readComputers = vi.fn(async () => []);
    const chat: ChatState = { ...emptyChatState() };
    const inventory = createComputerInventory({
      commands: {} as Commands,
      chat,
      updateChat: (patch) => {
        Object.assign(chat, patch);
      },
      accountId: () => "u1",
      readComputers,
      pageBotId: () => null,
      invalidateBotReads: vi.fn(),
      reloadPageBot: vi.fn(async () => {}),
      computerChangeGeneration: () => 0,
    });

    const reads = [
      inventory.refreshComputers({ coalesce: true }),
      inventory.refreshComputers({ coalesce: true }),
      inventory.refreshComputers({ coalesce: true }),
    ];
    expect(readComputers).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(50);
    await Promise.all(reads);
    expect(readComputers).toHaveBeenCalledTimes(1);
    inventory.dispose();
  });
});
