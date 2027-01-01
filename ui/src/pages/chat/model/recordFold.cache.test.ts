import type { StoreSetter } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Approval, Bot, Chat, Group, Message, RecordEvent, VaultRequest } from "@/shared/api";
import { type ConversationSnapshotDraft, createConversationCache } from "./conversationCache";
import { handleRecordEvent } from "./recordFold";
import type { RecordHost } from "./recordHost";
import { type ChatState, emptyChatState } from "./store";
import { createThreadCache, type ThreadSnapshotDraft } from "./threadCache";

function chat(id: string, bot: string): Chat {
  return { id, owner: "u1", bot, status: "idle", active_run: null, plan: null } as unknown as Chat;
}

function bot(id: string, owner = "u1"): Bot {
  return { id, owner, name: id } as unknown as Bot;
}

function message(id: string, chatId = "h1", seq = "1"): Message {
  return {
    id,
    chat: chatId,
    author: { kind: "user", id: "u1" },
    acting: "u1",
    text: id,
    at: "2026-01-01T00:00:00.000Z",
    seq,
    run: null,
    file: null,
  };
}

function group(
  id: string,
  owner = "u1",
  members: Group["members"] = [{ member: { kind: "user", id: "u1" }, role: "manage" }],
): Group {
  return {
    id,
    owner,
    name: id,
    created: "2026-01-01T00:00:00.000Z",
    members,
    status: "idle",
    active_runs: [],
  } as unknown as Group;
}

function snapshot(
  id: string,
  overrides: Partial<ConversationSnapshotDraft> = {},
): ConversationSnapshotDraft {
  return {
    kind: "chat",
    conversation: chat(id, id === "h1" ? "b1" : "b2"),
    messages: [],
    hasEarlierMessages: false,
    olderCursor: null,
    files: {},
    approvals: [],
    credentials: [],
    bot: null,
    computer: null,
    computerGeneration: 0,
    activity: null,
    stoppedActivity: null,
    ...overrides,
  };
}

function event(
  kind: RecordEvent["kind"],
  data: Record<string, unknown>,
  seq = "10",
  author: RecordEvent["author"] = { kind: "bot", id: "b1" },
): RecordEvent {
  return {
    seq,
    kind,
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author,
    data,
  } as unknown as RecordEvent;
}

function setup(
  overrides: Partial<ChatState> = {},
  options: { isBoardConversation?: (id: string) => boolean } = {},
) {
  const cache = createConversationCache();
  const threadCache = createThreadCache();
  const runs = new Map<string, string>([["r1", "h1"]]);
  const chatState: ChatState = {
    ...emptyChatState(),
    chats: [chat("h1", "b1"), chat("h2", "b2")],
    bots: [bot("b1"), bot("b2", "u2")],
    groups: [group("g1")],
    ...overrides,
  };
  const active = { id: "h2" as string | null };
  const updateChat = vi.fn((patch: Partial<ChatState>) => {
    Object.assign(chatState, patch);
  });
  const setChatState = ((update: (draft: ChatState) => void) => {
    if (typeof update === "function") update(chatState);
  }) as StoreSetter<ChatState>;
  const noteComputerChanged = vi.fn();
  const groupEvents = {
    read: () => ({ groups: chatState.groups, activeGroup: chatState.activeGroup }),
    write: (groups: Group[], activeGroup?: Group) => {
      chatState.groups = groups;
      if (activeGroup) chatState.activeGroup = activeGroup;
    },
    refreshGroups: vi.fn(),
    forgetGroup: vi.fn(),
    backToList: vi.fn(),
    retireActiveChat: vi.fn(),
    accountId: () => "u1",
    taskChanged: vi.fn(),
    boardChanged: vi.fn(),
  };
  const host = {
    notifications: { applyEvent: () => false },
    desktop: { notify: vi.fn() },
    chat: chatState,
    setChatState,
    updateChat,
    updateShell: vi.fn(),
    updateSettings: vi.fn(),
    updateSpacePolicy: vi.fn(),
    accountId: () => "u1",
    activeId: () => active.id,
    activeThreadId: () => null,
    pageBotId: () => null,
    view: () => "chats",
    settingsOpen: () => false,
    searchOpen: () => false,
    isMobile: () => false,
    readsConversation: () => false,
    isGroupStreamVisible: () => true,
    isSoloOwnerContainer: () => false,
    isBoardConversation: options.isBoardConversation ?? (() => false),
    isGroupConversation: (id: string) => chatState.groups.some((known) => known.id === id),
    botOfChat: () => null,
    record: () => ({ loadWorkspace: vi.fn(async () => {}) }),
    groupEvents,
    registry: {
      chatOf: (run: string) => runs.get(run) ?? null,
      noteRun: vi.fn(),
      noteMessageThread: vi.fn(),
      setThread: vi.fn(),
      noteRootRun: vi.fn(),
      threadOf: () => undefined,
      threadOfMessage: () => undefined,
      isSubagent: () => false,
      noteSubagent: vi.fn(),
      forgetSubagent: vi.fn(),
      titleOf: () => undefined,
      reviewContextOf: () => undefined,
      markSubagent: vi.fn(),
      seed: vi.fn(),
    },
    retention: {
      keepCard: vi.fn(),
      keepMessage: vi.fn(),
      attachCards: (messages: Message[]) => messages,
      withCards: (_chat: string, messages: Message[]) => messages,
    },
    cache,
    threadCache,
    noteComputerChanged,
    run: {
      keepsRun: () => true,
      isQuiet: () => false,
      isFollowing: () => false,
      isSettled: () => true,
      followed: () => null,
      settle: vi.fn(),
      settleChat: vi.fn(),
      refreshRunPlace: vi.fn(),
      advanceRun: vi.fn(),
      followRun: vi.fn(),
      resumeRun: vi.fn(),
      unquiet: vi.fn(),
      forgetRunIntents: vi.fn(),
    },
    runUsage: {
      adopt: () => ({ usage: null, sequence: "0" }),
      restore: () => null,
    },
    scheduler: {
      queueRefresh: vi.fn(),
      queueAttentionRefresh: vi.fn(),
      queueRefreshFiles: vi.fn(),
      queueRefreshApprovals: vi.fn(),
      queueRefreshVault: vi.fn(),
    },
    takeover: {},
    vault: {
      noteEvent: vi.fn(),
      applyRequestEvents: vi.fn(),
      applyCredentialAnswer: vi.fn(),
      refreshVault: vi.fn(async () => {}),
      noteVaultRequest: vi.fn(),
    },
    attention: {
      noteQuestionEvent: vi.fn(),
      noteApprovalEvent: vi.fn(),
      applyQuestionEvents: vi.fn(),
      applyApprovalEvents: vi.fn(),
      applyDecision: vi.fn(),
    },
    background: {
      isBackgroundRun: () => false,
      applyBackground: vi.fn(),
      setBackgroundStatus: vi.fn(),
      holdChatRun: vi.fn(),
    },
    groups: {
      refreshGroups: vi.fn(async () => {}),
      refreshGroupApprovals: vi.fn(),
      refreshGroupQuestions: vi.fn(),
      showGroupApproval: vi.fn(),
      expireGroupApproval: vi.fn(),
      answerGroupApproval: vi.fn(),
      reconcileGroupAudience: vi.fn(),
    },
    computers: {
      refreshComputers: vi.fn(async () => {}),
      refreshOpenComputers: vi.fn(async () => {}),
      noteSshAction: vi.fn(),
      takeSshAction: () => false,
      showsSshComputer: () => false,
    },
    bots: {
      refreshBots: vi.fn(async () => true),
      applyBotDeleted: vi.fn(async () => {}),
    },
    botPage: {
      reloadPageBot: vi.fn(async () => {}),
      refreshRules: vi.fn(),
      memoryChanged: vi.fn(),
    },
    automation: { applyEvent: () => false, loadHistory: vi.fn() },
    activity: {
      noteFile: vi.fn(),
      noteApprovalWait: vi.fn(),
      forgetPlan: vi.fn(),
      forgetRunIntents: vi.fn(),
    },
    forgetGroup: vi.fn(),
    rememberAnswerable: vi.fn(),
    forgetAnswerable: vi.fn(),
    rememberPendingUnknownUnread: vi.fn(),
    scheduleReadStateRefresh: vi.fn(),
    resumeScreenWait: vi.fn(),
    setPageEvents: vi.fn(),
    setBoardEvents: vi.fn(),
    setLibraryEvents: vi.fn(),
    setPeopleEvents: vi.fn(),
    setComputerEvents: vi.fn(),
    setRuleEvents: vi.fn(),
    setFileEvents: vi.fn(),
    setBoardContentEvents: vi.fn(),
    setProviderEvents: vi.fn(),
    setVaultEvents: vi.fn(),
    setTaskEvents: vi.fn(),
    refreshApprovalPreferences: vi.fn(),
    refreshFeatureFlags: vi.fn(),
  } as unknown as RecordHost;
  return { cache, threadCache, host, chatState, active, noteComputerChanged, updateChat };
}

describe("the record fold's conversation cache patches", () => {
  it("marks and appends an inactive Chat's live Message once", () => {
    const { cache, host, active } = setup();
    cache.save("h1", snapshot("h1", { messages: [message("m1")] }));
    handleRecordEvent(
      host,
      event("neha.message.added", {
        chat: "h1",
        message: "m2",
        text: "fresh",
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
      }),
    );
    const saved = cache.get("h1");
    expect(saved?.messages.map((entry) => entry.id)).toEqual(["m1", "m2"]);
    expect(saved?.dirty).toBe(true);

    handleRecordEvent(
      host,
      event("neha.message.added", {
        chat: "h1",
        message: "m2",
        text: "fresh",
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
      }),
    );
    expect(cache.get("h1")?.messages.map((entry) => entry.id)).toEqual(["m1", "m2"]);

    // The active Conversation updates live state; its cached copy waits for
    // the leave save instead of taking the inactive patch.
    active.id = "h1";
    handleRecordEvent(
      host,
      event("neha.message.added", {
        chat: "h1",
        message: "m3",
        text: "live",
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
      }),
    );
    expect(cache.get("h1")?.messages.map((entry) => entry.id)).toEqual(["m1", "m2"]);
  });

  it("appends a Group root but not a Group Thread reply", () => {
    const { cache, host } = setup();
    cache.save(
      "g1",
      snapshot("g1", {
        kind: "group",
        conversation: group("g1"),
        messages: [message("g-root", "g1")],
      }),
    );
    handleRecordEvent(
      host,
      event("neha.message.added", {
        chat: "g1",
        message: "g-reply",
        text: "thread reply",
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: "g-root",
      }),
    );
    expect(cache.get("g1")?.messages.map((entry) => entry.id)).toEqual(["g-root"]);
    expect(cache.get("g1")?.dirty).toBe(true);

    handleRecordEvent(
      host,
      event("neha.message.added", {
        chat: "g1",
        message: "g-next",
        text: "root",
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
      }),
    );
    expect(cache.get("g1")?.messages.map((entry) => entry.id)).toEqual(["g-root", "g-next"]);
  });

  it("patches Files, approvals, credentials, questions, and compacted reads", () => {
    const { cache, host } = setup();
    const approval = { approval: "a1", chat: "h1", run: "r1" } as unknown as Approval;
    const request = { request: "v1", chat: "h1", run: "r1" } as unknown as VaultRequest;
    cache.save(
      "h1",
      snapshot("h1", {
        files: { f1: { id: "f1" } as never },
        approvals: [approval],
        credentials: [request],
      }),
    );
    handleRecordEvent(host, event("neha.file.added", { chat: "h1", file: "f2" }));
    expect(cache.get("h1")?.dirty).toBe(true);
    handleRecordEvent(host, event("neha.file.deleted", { chat: "h1", file: "f1" }));
    expect(cache.get("h1")?.files).toEqual({});

    cache.save("h1", snapshot("h1", { approvals: [approval], credentials: [request] }));
    handleRecordEvent(
      host,
      event("neha.approval.decided", {
        approval: "a1",
        run: "r1",
        allow: true,
        lasting: true,
        user: "u1",
      }),
    );
    expect(cache.get("h1")?.approvals[0]?.decided).toBe(true);
    expect(cache.get("h1")?.approvals[0]?.decidedLasting).toBe(true);

    handleRecordEvent(
      host,
      event("neha.approval.expired", { approval: "a1", run: "r1", conversation: "h1" }),
    );
    expect(cache.get("h1")?.approvals[0]?.expired).toBe(true);

    handleRecordEvent(host, event("neha.credential.expired", { request: "v1", run: "r1" }));
    expect(cache.get("h1")?.credentials[0]?.expired).toBe(true);

    cache.save("h1", snapshot("h1"));
    handleRecordEvent(
      host,
      event("neha.question.decided", {
        question: "q1",
        run: "r1",
        decision: { kind: "answered", text: "yes" },
      }),
    );
    expect(cache.get("h1")?.dirty).toBe(true);

    cache.save("h1", snapshot("h1"));
    handleRecordEvent(host, event("neha.chat.compacted", { chat: "h1", summary: "s" }));
    expect(cache.get("h1")?.dirty).toBe(true);
  });

  it("clears a finished Run's cached activity", () => {
    const { cache, host } = setup();
    const activity = { run: "r1", step: 1, actions: [], plan: [], files: [] } as never;
    cache.save("h1", snapshot("h1", { activity }));
    handleRecordEvent(
      host,
      event("neha.run.finished", {
        run: "r1",
        status: "succeeded",
        error: null,
        usage: null,
      }),
    );
    expect(cache.get("h1")?.activity).toBeNull();
    expect(cache.get("h1")?.dirty).toBe(true);
  });

  it("marks Bot changes dirty, clears a moved Computer, and evicts deleted or unreadable Bots", () => {
    const { cache, host } = setup();
    cache.save(
      "h1",
      snapshot("h1", {
        conversation: chat("h1", "b1"),
        computer: { id: "p1" } as never,
      }),
    );
    handleRecordEvent(host, event("neha.bot.moved", { bot: "b1", from: "p1", to: "p2" }));
    expect(cache.get("h1")?.dirty).toBe(true);
    expect(cache.get("h1")?.computer).toBeNull();

    cache.save("h2", snapshot("h2", { conversation: chat("h2", "b2") }));
    handleRecordEvent(
      host,
      event("neha.bot.access.changed", { bot: "b2", access: { kind: "owner_only" } }),
    );
    expect(cache.get("h2")).toBeUndefined();

    const token = cache.beginFetch("h1");
    handleRecordEvent(host, event("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: [] }));
    expect(cache.get("h1")).toBeUndefined();
    expect(cache.invalidationVersion("h1")).toBeGreaterThan(0);
    expect(cache.commit("h1", token, snapshot("h1"))).toBe(false);
  });

  it("marks readable Bot updates dirty without evicting them", () => {
    const { cache, host } = setup();
    cache.save("h1", snapshot("h1", { conversation: chat("h1", "b1") }));
    handleRecordEvent(
      host,
      event("neha.bot.access.changed", { bot: "b1", access: { kind: "everyone" } }),
    );
    expect(cache.get("h1")?.dirty).toBe(true);
  });

  it("invalidates or evicts cached Groups on membership and authority events", () => {
    const { cache, host } = setup();
    cache.save("g1", snapshot("g1", { kind: "group", conversation: group("g1") }));
    for (const [kind, data] of [
      ["neha.group.state_changed", { group: "g1", status: "working" }],
      ["neha.group.archived", { group: "g1", archived: true }],
      [
        "neha.group.member_added",
        { group: "g1", member: { kind: "user", id: "u2" }, added_by: "u1" },
      ],
      [
        "neha.group.grant_set",
        { group: "g1", principal: { kind: "user", id: "u2" }, role: "read" },
      ],
    ] as const) {
      cache.save("g1", snapshot("g1", { kind: "group", conversation: group("g1") }));
      handleRecordEvent(host, event(kind, data));
      expect(cache.get("g1")?.dirty).toBe(true);
    }

    cache.save("g1", snapshot("g1", { kind: "group", conversation: group("g1") }));
    handleRecordEvent(
      host,
      event("neha.group.member_removed", {
        group: "g1",
        member: { kind: "user", id: "u1" },
        removed_by: "u1",
      }),
    );
    expect(cache.get("g1")).toBeUndefined();

    // Revoking another member's grant leaves this reader's cache intact, but
    // marks it dirty so a later return revalidates.
    cache.save("g1", snapshot("g1", { kind: "group", conversation: group("g1") }));
    handleRecordEvent(
      host,
      event("neha.group.grant_revoked", {
        group: "g1",
        principal: { kind: "user", id: "u2" },
      }),
    );
    expect(cache.get("g1")?.dirty).toBe(true);

    // Revoking the reader's own grant evicts the snapshot.
    cache.save("g1", snapshot("g1", { kind: "group", conversation: group("g1") }));
    handleRecordEvent(
      host,
      event("neha.group.grant_revoked", {
        group: "g1",
        principal: { kind: "user", id: "u1" },
      }),
    );
    expect(cache.get("g1")).toBeUndefined();

    // Revoking everyone only evicts when no explicit membership or ownership
    // still keeps the reader in the Group.
    cache.save("g1", snapshot("g1", { kind: "group", conversation: group("g1") }));
    handleRecordEvent(
      host,
      event("neha.group.grant_revoked", {
        group: "g1",
        principal: { kind: "everyone" },
      }),
    );
    expect(cache.get("g1")?.dirty).toBe(true);

    cache.save(
      "g2",
      snapshot("g2", {
        kind: "group",
        conversation: group("g2", "u2", [{ member: { kind: "user", id: "u2" }, role: "manage" }]),
      }),
    );
    handleRecordEvent(
      host,
      event("neha.group.grant_revoked", {
        group: "g2",
        principal: { kind: "everyone" },
      }),
    );
    expect(cache.get("g2")).toBeUndefined();

    cache.save("g1", snapshot("g1", { kind: "group", conversation: group("g1") }));
    handleRecordEvent(host, event("neha.group.deleted", { group: "g1", members: ["u1"] }));
    expect(cache.get("g1")).toBeUndefined();
  });

  it("patches a decided Approval across cached Conversations when its target cannot be resolved", () => {
    const { host, cache } = setup({ pending: {} });
    cache.save(
      "h1",
      snapshot("h1", {
        approvals: [
          { approval: "a1", chat: "h1", run: "r1", decided: false } as unknown as Approval,
        ],
      }),
    );
    handleRecordEvent(host, event("neha.approval.decided", { approval: "a1", allow: true }));
    expect(cache.get("h1")?.approvals[0]?.decided).toBe(true);
    expect(cache.get("h1")?.dirty).toBe(true);
  });

  it("moves the Computer generation on Computer events", () => {
    const { host, noteComputerChanged } = setup();
    handleRecordEvent(host, event("neha.computer.updated", { computer: "p1", name: "Desk" }));
    expect(noteComputerChanged).toHaveBeenCalled();
  });

  it("appends a live Message to a cached Thread once and stops after a gap", () => {
    const { threadCache, host } = setup();
    const root = message("t1", "g1", "1");
    threadCache.saveThread("g1", "t1", {
      messages: [root],
      hasEarlierMessages: false,
      olderCursor: null,
    } satisfies ThreadSnapshotDraft);
    const reply = {
      chat: "g1",
      message: "r1",
      text: "Thread reply",
      run: null,
      runs: [],
      mentions: [],
      all_bots: false,
      reply_to: "t1",
    };
    handleRecordEvent(host, event("neha.message.added", reply));
    expect(threadCache.getThread("g1", "t1")?.messages.map((entry) => entry.id)).toEqual([
      "t1",
      "r1",
    ]);
    expect(threadCache.getThread("g1", "t1")?.dirty).toBe(true);

    handleRecordEvent(host, event("neha.message.added", reply));
    expect(threadCache.getThread("g1", "t1")?.messages.map((entry) => entry.id)).toEqual([
      "t1",
      "r1",
    ]);

    threadCache.markAllGapped();
    handleRecordEvent(
      host,
      event("neha.message.added", {
        ...reply,
        message: "r2",
        text: "After gap",
      }),
    );
    expect(threadCache.getThread("g1", "t1")?.messages.map((entry) => entry.id)).toEqual([
      "t1",
      "r1",
    ]);
    expect(threadCache.getThread("g1", "t1")?.gapped).toBe(true);
  });

  it("appends a live Board Thread Message through the Board content branch", () => {
    const { threadCache, host } = setup({}, { isBoardConversation: (id) => id === "board1" });
    threadCache.saveThread("board1", "root", {
      messages: [message("root", "board1", "1")],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    handleRecordEvent(
      host,
      event("neha.message.added", {
        chat: "board1",
        message: "r1",
        text: "Board thread reply",
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: "root",
      }),
    );
    expect(threadCache.getThread("board1", "root")?.messages.map((entry) => entry.id)).toEqual([
      "root",
      "r1",
    ]);
  });

  it("evicts cached Group workspaces and Threads on deletion, self removal, and revocation", () => {
    const { threadCache, host } = setup();
    const saveAll = () => {
      threadCache.saveGroup("g1", { summaries: [], tasks: [] });
      threadCache.saveThread("g1", "t1", {
        messages: [message("t1", "g1")],
        hasEarlierMessages: false,
        olderCursor: null,
      });
      threadCache.saveGroup("g2", { summaries: [], tasks: [] });
      threadCache.saveThread("g2", "t1", {
        messages: [message("t1", "g2")],
        hasEarlierMessages: false,
        olderCursor: null,
      });
    };

    saveAll();
    const token = threadCache.beginThreadFetch("g1", "t2");
    handleRecordEvent(host, event("neha.group.deleted", { group: "g1", members: ["u1"] }));
    expect(threadCache.getGroup("g1")).toBeUndefined();
    expect(threadCache.getThread("g1", "t1")).toBeUndefined();
    expect(
      threadCache.commitThread("g1", "t2", token, {
        messages: [],
        hasEarlierMessages: false,
        olderCursor: null,
      }),
    ).toBe(false);
    expect(threadCache.getGroup("g2")).toBeDefined();
    expect(threadCache.getThread("g2", "t1")).toBeDefined();

    saveAll();
    handleRecordEvent(
      host,
      event("neha.group.member_removed", {
        group: "g1",
        member: { kind: "user", id: "u1" },
        removed_by: "u1",
      }),
    );
    expect(threadCache.getGroup("g1")).toBeUndefined();
    expect(threadCache.getThread("g1", "t1")).toBeUndefined();

    saveAll();
    handleRecordEvent(
      host,
      event("neha.group.grant_revoked", {
        group: "g1",
        principal: { kind: "user", id: "u1" },
      }),
    );
    expect(threadCache.getGroup("g1")).toBeUndefined();
    expect(threadCache.getThread("g1", "t1")).toBeUndefined();

    // The reader still owns g1, so revoking everyone keeps it readable but
    // marks the cached Group dirty.
    saveAll();
    handleRecordEvent(
      host,
      event("neha.group.grant_revoked", {
        group: "g1",
        principal: { kind: "everyone" },
      }),
    );
    expect(threadCache.getGroup("g1")?.dirty).toBe(true);

    saveAll();
    handleRecordEvent(
      host,
      event("neha.group.grant_revoked", {
        group: "g2",
        principal: { kind: "everyone" },
      }),
    );
    expect(threadCache.getGroup("g2")).toBeUndefined();
    expect(threadCache.getThread("g2", "t1")).toBeUndefined();

    saveAll();
    threadCache.saveThread("h1", "t1", {
      messages: [message("t1", "h1")],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    handleRecordEvent(
      host,
      event("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] }),
    );
    expect(threadCache.getThread("h1", "t1")).toBeUndefined();
    expect(threadCache.getThread("g1", "t1")).toBeUndefined();
    expect(threadCache.getGroup("g1")).toBeUndefined();

    saveAll();
    handleRecordEvent(host, event("neha.board.deleted", { board: "g1" }));
    expect(threadCache.getThread("g1", "t1")).toBeUndefined();
    expect(threadCache.getGroup("g1")).toBeDefined();
  });

  it("evicts cached Board Threads only when the Board is deleted or the reader loses access", () => {
    const { threadCache, host } = setup();
    const saveBoardThread = (board: string) => {
      threadCache.saveThread(board, "root", {
        messages: [message("root", board)],
        hasEarlierMessages: false,
        olderCursor: null,
      });
    };

    saveBoardThread("board1");
    handleRecordEvent(
      host,
      event("neha.board.grant_revoked", {
        board: "board1",
        principal: { kind: "user", id: "u2" },
      }),
    );
    expect(threadCache.getThread("board1", "root")).toBeDefined();

    handleRecordEvent(
      host,
      event("neha.board.grant_revoked", {
        board: "board1",
        principal: { kind: "bot", id: "b1" },
      }),
    );
    expect(threadCache.getThread("board1", "root")).toBeDefined();

    handleRecordEvent(
      host,
      event("neha.board.grant_revoked", {
        board: "board1",
        principal: { kind: "user", id: "u1" },
      }),
    );
    expect(threadCache.getThread("board1", "root")).toBeUndefined();

    saveBoardThread("board1");
    handleRecordEvent(
      host,
      event("neha.board.grant_revoked", {
        board: "board1",
        principal: { kind: "everyone" },
      }),
    );
    expect(threadCache.getThread("board1", "root")).toBeUndefined();

    saveBoardThread("board1");
    handleRecordEvent(host, event("neha.board.deleted", { board: "board1" }));
    expect(threadCache.getThread("board1", "root")).toBeUndefined();
  });

  it("clears local Thread unread and marks inactive caches dirty for a Thread archive event", () => {
    const { cache, threadCache, host, chatState } = setup();
    chatState.unreadThreads = {
      g1: { t1: { thread: "t1", latest_seq: "19" } as never },
    };
    cache.save(
      "g1",
      snapshot("g1", {
        kind: "group",
        conversation: group("g1"),
      }),
    );
    threadCache.saveGroup("g1", { summaries: [], tasks: [] });

    handleRecordEvent(
      host,
      event(
        "neha.thread.archived",
        { chat: "g1", thread: "t1", archived: true, source: "manual" },
        "20",
      ),
    );
    expect(chatState.unreadThreads.g1).toBeUndefined();
    expect(chatState.readSeqs["g1/t1"]).toBe("20");
    expect(host.scheduler.queueAttentionRefresh).toHaveBeenCalledTimes(1);
    expect(threadCache.getGroup("g1")?.dirty).toBe(true);
    expect(cache.get("g1")?.dirty).toBe(true);
  });
});
