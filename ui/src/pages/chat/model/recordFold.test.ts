import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Bot, RecordEvent } from "@/shared/api";
import { createWorkPlanStore } from "@/shared/lib/chat";
import { createAttentionRuntime } from "./attentionRuntime";
import { handleRecordEvent } from "./recordFold";
import type { RecordHost } from "./recordHost";
import { createLiveRetention } from "./retention";
import { createRunActivity } from "./runActivity";
import { createRunRegistry } from "./runRegistry";
import { type ChatState, emptyChatState } from "./store";

function bot(description: string): Bot {
  return {
    id: "b1",
    owner: "u1",
    name: "Scout",
    description,
  } as unknown as Bot;
}

function host(known: Bot, opened: string | null = null) {
  const updateChat = vi.fn((patch: Partial<ChatState>) => patch);
  const refreshBots = vi.fn(() => Promise.resolve(true));
  const reloadPageBot = vi.fn(() => Promise.resolve());
  const refreshRules = vi.fn();
  const setRuleEvents = vi.fn();
  const setPeopleEvents = vi.fn();
  const setComputerEvents = vi.fn();
  const refreshComputers = vi.fn();
  const refreshApprovalPreferences = vi.fn();
  const refreshFeatureFlags = vi.fn();
  const queueAttentionRefresh = vi.fn();
  const stub = {
    notifications: { applyEvent: () => false },
    desktop: { notify: vi.fn() },
    bots: { refreshBots },
    botPage: { reloadPageBot, refreshRules },
    computers: { refreshComputers },
    scheduler: { queueAttentionRefresh },
    chat: { bots: [known], activeBot: known, pageBot: known },
    accountId: () => "u1",
    pageBotId: () => opened,
    updateChat,
    setRuleEvents,
    setPeopleEvents,
    setComputerEvents,
    refreshComputers,
    refreshApprovalPreferences,
    refreshFeatureFlags,
  } as unknown as RecordHost;
  return {
    host: stub,
    updateChat,
    refreshBots,
    reloadPageBot,
    refreshRules,
    setRuleEvents,
    setPeopleEvents,
    setComputerEvents,
    refreshComputers,
    refreshApprovalPreferences,
    refreshFeatureFlags,
    queueAttentionRefresh,
  };
}

function updatedEvent(data: Record<string, unknown>): RecordEvent {
  return {
    seq: "5",
    kind: "neha.bot.updated",
    version: 1,
    at: "2026-01-02T10:00:00.000Z",
    author: { kind: "user", id: "u2" },
    data,
  } as unknown as RecordEvent;
}

function actionStartedEvent(data: Record<string, unknown>): RecordEvent {
  return {
    seq: "6",
    kind: "neha.action.started",
    version: 1,
    at: "2026-01-02T10:00:00.000Z",
    author: { kind: "bot", id: "b1" },
    data: {
      run: "r1",
      step: 2,
      action: "a1",
      tool: "screen_act",
      server: null,
      computer: "c1",
      ...data,
    },
  } as unknown as RecordEvent;
}

function actionHost() {
  const startAction = vi.fn();
  const finishAction = vi.fn();
  const finishStoppedAction = vi.fn();
  const rememberActionIntent = vi.fn();
  const cachedActionIntent = vi.fn(() => null);
  const forgetActionIntent = vi.fn();
  const forgetRunIntents = vi.fn();
  const stub = {
    notifications: { applyEvent: () => false },
    desktop: { notify: vi.fn() },
    groupEvents: {},
    automation: { applyEvent: () => false },
    run: { keepsRun: () => true, settleRacedWait: vi.fn() },
    activity: {
      startAction,
      finishAction,
      finishStoppedAction,
      rememberActionIntent,
      cachedActionIntent,
      forgetActionIntent,
      forgetRunIntents,
    },
    chat: { computers: [] },
    computers: {
      noteSshAction: vi.fn(),
      takeSshAction: vi.fn(() => false),
      showsSshComputer: vi.fn(() => false),
      refreshOpenComputers: vi.fn(),
    },
    scheduler: { queueRefresh: vi.fn() },
  } as unknown as RecordHost;
  return {
    host: stub,
    startAction,
    finishAction,
    finishStoppedAction,
    rememberActionIntent,
    cachedActionIntent,
    forgetActionIntent,
    forgetRunIntents,
  };
}

describe("Bot update events", () => {
  it("updates a shared Bot's description without another read", () => {
    const world = host(bot("Old"));
    handleRecordEvent(world.host, updatedEvent({ bot: "b1", description: "Runs the parser." }));
    expect(world.updateChat).toHaveBeenCalledTimes(1);
    const patch = world.updateChat.mock.calls[0]?.[0];
    expect(patch?.bots?.[0]?.description).toBe("Runs the parser.");
    expect(patch?.activeBot?.description).toBe("Runs the parser.");
    expect(patch?.pageBot?.description).toBe("Runs the parser.");
    // The page still reads the authoritative Bot; the patch only closes the
    // gap until that answer lands.
    expect(world.refreshBots).toHaveBeenCalled();
  });

  it("clears a shared Bot's description in place", () => {
    const world = host(bot("Old"));
    handleRecordEvent(world.host, updatedEvent({ bot: "b1", clear_description: true }));
    expect(world.updateChat).toHaveBeenCalledTimes(1);
    const patch = world.updateChat.mock.calls[0]?.[0];
    const patched = patch?.bots?.[0];
    expect(patched).toBeDefined();
    // The clear has to overwrite the old value, not merely omit the field.
    expect(Object.hasOwn(patched ?? {}, "description")).toBe(true);
    expect(patched?.description).toBeUndefined();
    expect(patch?.activeBot?.description).toBeUndefined();
    expect(patch?.pageBot?.description).toBeUndefined();
  });
});

describe("User removal events", () => {
  it("refreshes the Bot roster and an open Bot page after a Member leaves", async () => {
    const world = host(bot("Old"), "b1");
    handleRecordEvent(world.host, {
      seq: "7",
      kind: "neha.user.removed",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { user: "u3" },
    } as unknown as RecordEvent);

    expect(world.setPeopleEvents).toHaveBeenCalledTimes(1);
    expect(world.queueAttentionRefresh).toHaveBeenCalledTimes(1);
    expect(world.refreshBots).toHaveBeenCalledTimes(1);
    await vi.waitFor(() => expect(world.reloadPageBot).toHaveBeenCalledWith("b1"));
  });

  it("refreshes the roster without reloading when no Bot page is open", async () => {
    const world = host(bot("Old"));
    handleRecordEvent(world.host, {
      seq: "7",
      kind: "neha.user.removed",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { user: "u1" },
    } as unknown as RecordEvent);

    expect(world.setPeopleEvents).toHaveBeenCalledTimes(1);
    expect(world.refreshBots).toHaveBeenCalledTimes(1);
    await Promise.resolve();
    expect(world.reloadPageBot).not.toHaveBeenCalled();
  });

  it("does not reload an open Bot page for a cancelled roster read", async () => {
    const world = host(bot("Old"), "b1");
    world.refreshBots.mockResolvedValueOnce(false);
    handleRecordEvent(world.host, {
      seq: "7",
      kind: "neha.user.removed",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { user: "u3" },
    } as unknown as RecordEvent);

    expect(world.refreshBots).toHaveBeenCalledTimes(1);
    await Promise.resolve();
    await Promise.resolve();
    expect(world.reloadPageBot).not.toHaveBeenCalled();
  });

  it("does not reload an open Bot page after a cancelled Bot update read", async () => {
    const world = host(bot("Old"), "b1");
    world.refreshBots.mockResolvedValueOnce(false);
    handleRecordEvent(world.host, updatedEvent({ bot: "b1", description: "Runs the parser." }));

    expect(world.refreshBots).toHaveBeenCalledTimes(1);
    await Promise.resolve();
    await Promise.resolve();
    expect(world.reloadPageBot).not.toHaveBeenCalled();
  });
});

describe("Computer app policy events", () => {
  it("refreshes the Computer list for grants, revocations, and foreground policy changes", () => {
    const events = [
      {
        kind: "neha.computer.app_grant_set",
        data: {
          computer: "c1",
          app_id: "com.apple.Safari",
          app_name: "Safari",
          allow_foreground: false,
        },
      },
      {
        kind: "neha.computer.app_grant_revoked",
        data: { computer: "c1", app_id: "com.apple.Safari" },
      },
      {
        kind: "neha.computer.foreground_policy_set",
        data: { computer: "c1", require_foreground_consent: false },
      },
    ] as const;
    for (const event of events) {
      const world = host(bot("Scout"));
      handleRecordEvent(world.host, {
        seq: "8",
        version: 1,
        at: "2026-01-02T10:00:00.000Z",
        author: { kind: "user", id: "u1" },
        ...event,
      } as unknown as RecordEvent);
      expect(world.setComputerEvents).toHaveBeenCalledTimes(1);
      expect(world.refreshComputers).toHaveBeenCalledWith({ coalesce: true });
    }
  });
});

describe("Action started events", () => {
  it("buffers a safe intent before the Run is followed and forgets it when the action ends", () => {
    const world = actionHost();
    // The initial record replay can arrive before the Chat selects this Run.
    (world.host.run as unknown as { keepsRun: () => boolean }).keepsRun = () => false;
    const started = actionStartedEvent({
      arguments: { actions: [{ kind: "left_click", x: 12, y: 34 }] },
    });
    handleRecordEvent(world.host, started);
    expect(world.rememberActionIntent).toHaveBeenCalledWith("r1", "a1", {
      kind: "click",
      point: { x: 12, y: 34 },
    });
    expect(world.startAction).not.toHaveBeenCalled();

    handleRecordEvent(world.host, {
      ...started,
      kind: "neha.action.finished",
      data: { ...started.data, status: "unknown" },
    } as unknown as RecordEvent);
    expect(world.forgetActionIntent).toHaveBeenCalledWith("r1", "a1");
  });

  it("derives a screen intent from screen_act arguments and drops typed text", () => {
    const world = actionHost();
    handleRecordEvent(
      world.host,
      actionStartedEvent({
        arguments: {
          actions: [
            { kind: "left_click", x: 12, y: 34, text: "hunter2" },
            { kind: "type", text: "hunter2" },
          ],
        },
      }),
    );
    expect(world.startAction).toHaveBeenCalledTimes(1);
    expect(world.startAction).toHaveBeenCalledWith(
      "r1",
      2,
      "a1",
      "screen_act",
      null,
      "c1",
      {
        kind: "click",
        point: { x: 12, y: 34 },
      },
      "click → type",
      "2026-01-02T10:00:00.000Z",
    );
    expect(JSON.stringify(world.startAction.mock.calls)).not.toContain("hunter2");
  });

  it("names a typed secret only by kind, with no entry or field", () => {
    const world = actionHost();
    handleRecordEvent(
      world.host,
      actionStartedEvent({
        arguments: {
          actions: [{ kind: "type_secret", entry: "amazon-login", field: "password" }],
        },
      }),
    );
    expect(world.startAction).toHaveBeenCalledWith(
      "r1",
      2,
      "a1",
      "screen_act",
      null,
      "c1",
      {
        kind: "secret",
      },
      "type secret",
      "2026-01-02T10:00:00.000Z",
    );
    const serialized = JSON.stringify(world.startAction.mock.calls);
    expect(serialized).not.toContain("amazon-login");
    expect(serialized).not.toContain("password");
  });

  it("derives a screenshot intent and leaves other tools without one", () => {
    const shot = actionHost();
    handleRecordEvent(shot.host, actionStartedEvent({ tool: "screenshot", arguments: {} }));
    expect(shot.startAction).toHaveBeenCalledWith(
      "r1",
      2,
      "a1",
      "screenshot",
      null,
      "c1",
      {
        kind: "screenshot",
      },
      null,
      "2026-01-02T10:00:00.000Z",
    );

    const shell = actionHost();
    handleRecordEvent(
      shell.host,
      actionStartedEvent({ tool: "shell", arguments: { command: "ls" } }),
    );
    expect(shell.startAction).toHaveBeenCalledWith(
      "r1",
      2,
      "a1",
      "shell",
      null,
      "c1",
      null,
      "ls",
      "2026-01-02T10:00:00.000Z",
    );

    const external = actionHost();
    handleRecordEvent(
      external.host,
      actionStartedEvent({
        server: "mcp-server",
        arguments: { actions: [{ kind: "left_click", x: 1, y: 2 }] },
      }),
    );
    expect(external.startAction).toHaveBeenCalledWith(
      "r1",
      2,
      "a1",
      "screen_act",
      "mcp-server",
      "c1",
      null,
      null,
      "2026-01-02T10:00:00.000Z",
    );
  });

  it("passes the deterministic result cue of a finished action to the activity", () => {
    const shell = actionHost();
    const shellFinished = {
      seq: "6",
      kind: "neha.action.finished",
      version: 1,
      at: "2026-01-02T10:00:01.000Z",
      author: { kind: "bot", id: "b1" },
      data: {
        run: "r1",
        step: 2,
        action: "a1",
        tool: "shell",
        server: null,
        status: "succeeded",
        output: "",
        truncated: false,
        omitted_bytes: 0,
        shell: { exit_code: 2 },
        error: null,
        image: null,
      },
    } as unknown as RecordEvent;
    handleRecordEvent(shell.host, shellFinished);
    expect(shell.finishAction).toHaveBeenCalledWith(
      "r1",
      2,
      "a1",
      "succeeded",
      null,
      null,
      "exit 2",
    );

    const list = actionHost();
    handleRecordEvent(list.host, {
      ...shellFinished,
      data: {
        ...shellFinished.data,
        action: "a2",
        tool: "list_files",
        output: "a.txt\nb.txt\n",
        shell: null,
      },
    } as unknown as RecordEvent);
    expect(list.finishAction).toHaveBeenCalledWith(
      "r1",
      2,
      "a2",
      "succeeded",
      null,
      null,
      "2 entries",
    );
  });

  it("propagates live process_start labels to process_read/write/stop and clears them on reuse or run end", () => {
    const activity = createRunActivity({
      activeId: () => "h1",
      runChatOf: () => "h1",
      botOf: () => "b1",
      usageOf: () => null,
    });
    const startAction = vi.spyOn(activity, "startAction");
    const stub = {
      notifications: { applyEvent: () => false },
      desktop: { notify: vi.fn() },
      groupEvents: {},
      automation: { applyEvent: () => false, loadHistory: vi.fn() },
      registry: {
        isSubagent: () => false,
        chatOf: () => "h1",
      },
      background: {
        isBackgroundRun: () => false,
        applyBackground: vi.fn(),
        holdChatRun: vi.fn(),
      },
      groups: { reconcileGroupAudience: vi.fn(), refreshGroups: vi.fn() },
      run: {
        keepsRun: () => true,
        settleRacedWait: vi.fn(),
        isQuiet: () => false,
        isFollowing: () => false,
        isSettled: () => true,
        followed: () => null,
      },
      runUsage: { adopt: () => ({ usage: null }) },
      activity,
      chat: { computers: [], standing: { history: {} }, messages: [], activeGroup: null },
      accountId: () => "u1",
      isGroupConversation: () => false,
      computers: {
        noteSshAction: vi.fn(),
        takeSshAction: vi.fn(() => false),
        showsSshComputer: vi.fn(() => false),
        refreshOpenComputers: vi.fn(),
      },
      scheduler: { queueRefresh: vi.fn() },
    } as unknown as RecordHost;

    // 1. Start and finish a labeled process_start in r1.
    handleRecordEvent(
      stub,
      actionStartedEvent({
        run: "r1",
        action: "a-start",
        tool: "process_start",
        arguments: { label: "运行测试", command: "cargo test" },
      }),
    );
    handleRecordEvent(stub, {
      seq: "7",
      kind: "neha.action.finished",
      version: 1,
      at: "2026-01-02T10:00:01.000Z",
      author: { kind: "bot", id: "b1" },
      data: {
        run: "r1",
        step: 2,
        action: "a-start",
        tool: "process_start",
        server: null,
        status: "succeeded",
        output: '{"session":"sess-1"}',
        truncated: false,
        omitted_bytes: 0,
        error: null,
        image: null,
      },
    } as unknown as RecordEvent);

    // 2. Follow-up process_read / process_write / process_stop in r1 inherit the label.
    for (const [idx, tool] of ["process_read", "process_write", "process_stop"].entries()) {
      handleRecordEvent(
        stub,
        actionStartedEvent({
          run: "r1",
          action: `a-follow-${idx}`,
          tool,
          arguments: { session_id: "sess-1" },
        }),
      );
      expect(startAction).toHaveBeenLastCalledWith(
        "r1",
        2,
        `a-follow-${idx}`,
        tool,
        null,
        "c1",
        null,
        "运行测试",
        "2026-01-02T10:00:00.000Z",
      );
    }

    // 3. Another Run never sees r1's label, and unknown session_id never leaks.
    handleRecordEvent(
      stub,
      actionStartedEvent({
        run: "r2",
        action: "a-other-run",
        tool: "process_read",
        arguments: { session_id: "sess-1" },
      }),
    );
    expect(startAction).toHaveBeenLastCalledWith(
      "r2",
      2,
      "a-other-run",
      "process_read",
      null,
      "c1",
      null,
      null,
      "2026-01-02T10:00:00.000Z",
    );

    // 4. Failed / truncated / omitted_bytes > 0 process_start does not record a label.
    for (const [idx, bad] of [
      { status: "failed", truncated: false, omitted_bytes: 0 },
      { status: "succeeded", truncated: true, omitted_bytes: 0 },
      { status: "succeeded", truncated: false, omitted_bytes: 8 },
    ].entries()) {
      handleRecordEvent(
        stub,
        actionStartedEvent({
          run: "r1",
          action: `a-bad-${idx}`,
          tool: "process_start",
          arguments: { label: "Bad label", command: "sleep 1" },
        }),
      );
      handleRecordEvent(stub, {
        seq: `1${idx}`,
        kind: "neha.action.finished",
        version: 1,
        at: "2026-01-02T10:00:02.000Z",
        author: { kind: "bot", id: "b1" },
        data: {
          run: "r1",
          step: 2,
          action: `a-bad-${idx}`,
          tool: "process_start",
          server: null,
          output: `{"session":"sess-bad-${idx}"}`,
          error: null,
          image: null,
          ...bad,
        },
      } as unknown as RecordEvent);
      expect(activity.processLabelsOf("r1")?.get(`sess-bad-${idx}`)).toBeUndefined();
    }

    // 5. Reusing sess-1 with an unlabeled process_start clears the stale label.
    handleRecordEvent(
      stub,
      actionStartedEvent({
        run: "r1",
        action: "a-unlabeled",
        tool: "process_start",
        arguments: { command: "sleep 1" },
      }),
    );
    handleRecordEvent(stub, {
      seq: "20",
      kind: "neha.action.finished",
      version: 1,
      at: "2026-01-02T10:00:03.000Z",
      author: { kind: "bot", id: "b1" },
      data: {
        run: "r1",
        step: 2,
        action: "a-unlabeled",
        tool: "process_start",
        server: null,
        status: "succeeded",
        output: '{"session":"sess-1"}',
        truncated: false,
        omitted_bytes: 0,
        error: null,
        image: null,
      },
    } as unknown as RecordEvent);
    handleRecordEvent(
      stub,
      actionStartedEvent({
        run: "r1",
        action: "a-read-after-clear",
        tool: "process_read",
        arguments: { session_id: "sess-1" },
      }),
    );
    expect(startAction).toHaveBeenLastCalledWith(
      "r1",
      2,
      "a-read-after-clear",
      "process_read",
      null,
      "c1",
      null,
      null,
      "2026-01-02T10:00:00.000Z",
    );

    // 6. Finishing the Run forgets all tracked labels for that Run.
    activity.recordProcessLabel("r1", "sess-cleanup", "Build");
    expect(activity.processLabelsOf("r1")?.get("sess-cleanup")).toBe("Build");
    handleRecordEvent(stub, {
      seq: "21",
      kind: "neha.run.finished",
      version: 1,
      at: "2026-01-02T10:00:04.000Z",
      author: { kind: "bot", id: "b1" },
      data: { run: "r1", status: "succeeded", error: null },
    } as unknown as RecordEvent);
    expect(activity.processLabelsOf("r1")).toBeUndefined();
  });
});

function subagentHost() {
  const registerSubagent = vi.fn();
  const noteSubagentStatus = vi.fn();
  const noteStartedAt = vi.fn();
  const noteRun = vi.fn();
  const noteSubagent = vi.fn();
  const forgetSubagent = vi.fn();
  const settle = vi.fn();
  const forgetRunIntents = vi.fn();
  const draft = {
    pending: {},
    groupApprovals: {},
    attention: { approvals: {}, questions: {}, requests: {}, takeovers: {} },
    questions: {},
    requests: {},
    approvals: [],
    credentials: [],
  };
  const setChatState = vi.fn((update: unknown) => {
    if (typeof update === "function") {
      (update as (value: typeof draft) => void)(draft);
    }
  });
  const stub = {
    notifications: { applyEvent: () => false },
    desktop: { notify: vi.fn() },
    groupEvents: {},
    automation: { applyEvent: () => false, loadHistory: vi.fn() },
    registry: {
      noteRun,
      noteSubagent,
      isSubagent: () => true,
      forgetSubagent,
      markSubagent: vi.fn(),
      chatOf: () => "h1",
    },
    background: {
      isBackgroundRun: () => false,
      applyBackground: vi.fn(),
      holdChatRun: vi.fn(),
    },
    run: {
      isFollowing: () => false,
      isQuiet: () => false,
      settle,
      refreshRunPlace: vi.fn(),
    },
    groups: { reconcileGroupAudience: vi.fn(), refreshGroups: vi.fn() },
    activity: {
      registerSubagent,
      noteSubagentStatus,
      noteStartedAt,
      forgetRunIntents,
    },
    chat: { computers: [] },
    computers: {
      takeSshAction: () => false,
      showsSshComputer: () => false,
      refreshOpenComputers: vi.fn(),
    },
    isGroupConversation: () => false,
    activeId: () => null,
    setChatState,
    scheduler: { queueRefresh: vi.fn() },
  } as unknown as RecordHost;
  return {
    host: stub,
    registerSubagent,
    noteSubagentStatus,
    noteStartedAt,
    noteRun,
    noteSubagent,
    forgetSubagent,
    settle,
    forgetRunIntents,
  };
}

function runEvent(
  kind: "neha.run.queued" | "neha.run.started" | "neha.run.finished",
  data: Record<string, unknown>,
  at = "2026-01-02T10:00:00.000Z",
): RecordEvent {
  return {
    seq: "9",
    kind,
    version: 1,
    at,
    author: { kind: "bot", id: "b1" },
    data,
  } as unknown as RecordEvent;
}

function messageHost() {
  const state = emptyChatState();
  const retention = createLiveRetention();
  const setChatState = ((update: unknown) => {
    if (typeof update === "function") (update as (draft: ChatState) => void)(state);
    else if (update && typeof update === "object") Object.assign(state, update);
  }) as unknown as RecordHost["setChatState"];
  const host = {
    notifications: { applyEvent: () => false },
    desktop: { notify: vi.fn() },
    automation: { applyEvent: () => false },
    accountId: () => "u1",
    chat: state,
    setChatState,
    updateChat: vi.fn(),
    isBoardConversation: () => false,
    activeId: () => "h1",
    registry: { noteRun: vi.fn() },
    run: { isQuiet: () => false },
    readsConversation: () => true,
    retention,
    scheduler: { queueRefresh: vi.fn() },
  } as unknown as RecordHost;
  return { host, retention };
}

describe("live Message Files", () => {
  it("keeps the canonical legacy File first and retains Files-only events", () => {
    const world = messageHost();
    handleRecordEvent(world.host, {
      seq: "2",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: {
        chat: "h1",
        message: "m1",
        text: "",
        file: "f2",
        files: ["f3", "f2", "f1"],
      },
    } as unknown as RecordEvent);
    handleRecordEvent(world.host, {
      seq: "3",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T10:00:01.000Z",
      author: { kind: "user", id: "u1" },
      data: {
        chat: "h1",
        message: "m2",
        text: "",
        files: ["f4", "f5"],
      },
    } as unknown as RecordEvent);

    expect(world.retention.withCards("h1", [])).toMatchObject([
      { id: "m1", file: "f2", files: ["f2", "f3", "f1"] },
      { id: "m2", file: null, files: ["f4", "f5"] },
    ]);
    expect(world.host.scheduler.queueRefresh).toHaveBeenCalledTimes(2);
    expect(world.host.scheduler.queueRefresh).toHaveBeenLastCalledWith({
      messages: true,
      files: true,
    });
  });
});

describe("live external channel attribution", () => {
  function addedEvent(seq: string, data: Record<string, unknown>): RecordEvent {
    return {
      seq,
      kind: "neha.message.added",
      version: 6,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { chat: "h1", message: `m${seq}`, text: "hello", ...data },
    } as unknown as RecordEvent;
  }

  it("folds a valid source_channel into the live Message", () => {
    const world = messageHost();
    handleRecordEvent(world.host, addedEvent("1", { source_channel: "weixin" }));
    handleRecordEvent(world.host, addedEvent("2", { source_channel: "telegram" }));
    expect(world.retention.withCards("h1", [])).toMatchObject([
      { id: "m1", source_channel: "weixin" },
      { id: "m2", source_channel: "telegram" },
    ]);
  });

  it("ignores an unknown source_channel value", () => {
    const world = messageHost();
    handleRecordEvent(world.host, addedEvent("1", { source_channel: "slack" }));
    handleRecordEvent(world.host, addedEvent("2", { source_channel: 7 }));
    const kept = world.retention.withCards("h1", []);
    expect(kept).toHaveLength(2);
    expect(kept.every((message) => !("source_channel" in message))).toBe(true);
  });
});

describe("live roster previews of skill_save Cards", () => {
  function addedEvent(seq: string, data: Record<string, unknown>): RecordEvent {
    return {
      seq,
      kind: "neha.message.added",
      version: 1,
      at: `2026-01-02T10:00:0${seq}.000Z`,
      author: { kind: "bot", id: "b1" },
      data: { chat: "h1", message: `m${seq}`, ...data },
    } as unknown as RecordEvent;
  }

  it("keeps the last Message's preview when a skill_save Card lands", () => {
    const world = messageHost();
    handleRecordEvent(world.host, addedEvent("1", { text: "hello" }));
    handleRecordEvent(
      world.host,
      addedEvent("2", {
        text: "",
        card: { kind: "skill_save", state: "saved" },
      }),
    );

    expect(world.host.chat.previews.h1).toEqual({
      text: "hello",
      file: false,
      card: false,
      at: "2026-01-02T10:00:01.000Z",
    });
    // Only the preview skips the Card: the live retention still holds it.
    expect(world.retention.withCards("h1", [])).toMatchObject([
      { id: "m1" },
      { id: "m2", card: { kind: "skill_save" } },
    ]);
  });

  it("leaves a Chat whose only Message is a skill_save Card without a preview", () => {
    const world = messageHost();
    handleRecordEvent(
      world.host,
      addedEvent("1", { text: "", card: { kind: "skill_save", state: "saved" } }),
    );

    expect(world.host.chat.previews.h1).toBeUndefined();
    expect(world.retention.withCards("h1", [])).toMatchObject([
      { id: "m1", card: { kind: "skill_save" } },
    ]);
  });
});

describe("Subagent key nodes in the parent Run's activity", () => {
  it("registers a queued child on its parent Run and stamps the queued time", () => {
    const world = subagentHost();
    handleRecordEvent(
      world.host,
      runEvent("neha.run.queued", {
        chat: "h1",
        run: "child-1",
        bot: "b2",
        origin: "subagent",
        subagent: "s1",
        subagent_title: "Research",
        subagent_parent: "parent-1",
      }),
    );
    expect(world.registerSubagent).toHaveBeenCalledWith("parent-1", {
      run: "child-1",
      title: "Research",
      status: "running",
      at: "2026-01-02T10:00:00.000Z",
      bot: "b2",
    });
    expect(world.noteStartedAt).toHaveBeenCalledWith("child-1", "2026-01-02T10:00:00.000Z");
  });

  it("marks the child's node running when its Run starts, without a card of its own", () => {
    const world = subagentHost();
    handleRecordEvent(
      world.host,
      runEvent("neha.run.started", {
        chat: "h1",
        run: "child-1",
        bot: "b2",
        subagent: "s1",
        subagent_title: "Research",
      }),
    );
    expect(world.noteSubagentStatus).toHaveBeenCalledWith("child-1", "running");
    expect(world.noteStartedAt).not.toHaveBeenCalled();
  });

  it("maps each finished child status onto its node and keeps the node", () => {
    for (const [recorded, nodeStatus] of [
      ["succeeded", "succeeded"],
      ["failed", "failed"],
      ["cancelled", "stopped"],
    ] as const) {
      const world = subagentHost();
      handleRecordEvent(
        world.host,
        runEvent("neha.run.finished", { run: "child-1", status: recorded, error: null }),
      );
      expect(world.noteSubagentStatus).toHaveBeenCalledWith("child-1", nodeStatus);
      expect(world.forgetSubagent).toHaveBeenCalledWith("child-1");
    }
  });
});

describe("Settings events", () => {
  it("reads the approval preferences again when another client changes the review Model", () => {
    const world = host(bot("Old"));
    handleRecordEvent(world.host, {
      seq: "7",
      kind: "neha.space.review_model",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u2" },
      data: { model: "m2" },
    } as unknown as RecordEvent);
    expect(world.refreshApprovalPreferences).toHaveBeenCalledTimes(1);
  });

  it("asks the open Bot page and Settings to read rules again after a rule change", () => {
    const world = host(bot("Old"));
    handleRecordEvent(world.host, {
      seq: "8",
      kind: "neha.rule.added",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u2" },
      data: {
        rule: "r1",
        bot: "b1",
        user: "u2",
        effect: "ask",
        tool: "shell",
        command_prefix: null,
        path_prefix: null,
      },
    } as unknown as RecordEvent);
    expect(world.refreshRules).toHaveBeenCalledTimes(1);
    expect(world.setRuleEvents).toHaveBeenCalledTimes(1);
    const update = world.setRuleEvents.mock.calls[0]?.[0] as (count: number) => number;
    expect(update(4)).toBe(5);
  });

  it("announces the User's own approval exception changes through the Settings counter", () => {
    for (const [kind, data] of [
      [
        "neha.approval_exception.added",
        {
          user: "u1",
          id: "e1",
          effect: "ask",
          text: "Ask before deleting files",
          enabled: true,
          created_at: 1,
        },
      ],
      ["neha.approval_exception.removed", { user: "u1", id: "e1" }],
      ["neha.approval_exception.toggled", { user: "u1", id: "builtin:payments", enabled: false }],
    ] as const) {
      const world = host(bot("Old"));
      handleRecordEvent(world.host, {
        seq: "9",
        kind,
        version: 1,
        at: "2026-01-02T10:00:00.000Z",
        author: { kind: "user", id: "u1" },
        data,
      } as unknown as RecordEvent);
      expect(world.setRuleEvents).toHaveBeenCalledTimes(1);
      const update = world.setRuleEvents.mock.calls[0]?.[0] as (count: number) => number;
      expect(update(6)).toBe(7);
      expect(world.refreshRules).not.toHaveBeenCalled();
    }

    const foreign = host(bot("Old"));
    handleRecordEvent(foreign.host, {
      seq: "10",
      kind: "neha.approval_exception.toggled",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u2" },
      data: { user: "u2", id: "builtin:payments", enabled: false },
    } as unknown as RecordEvent);
    expect(foreign.setRuleEvents).not.toHaveBeenCalled();
  });

  it("refreshes feature flags on live Labs changes and role updates", () => {
    const labsWorld = host(bot("Old"));
    handleRecordEvent(labsWorld.host, {
      seq: "11",
      kind: "neha.labs.set",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { key: "test_space_lab", scope: "space", enabled: true },
    } as unknown as RecordEvent);
    expect(labsWorld.refreshFeatureFlags).toHaveBeenCalledTimes(1);

    for (const kind of ["neha.user.updated", "neha.user.transferred"] as const) {
      const roleWorld = host(bot("Old"));
      handleRecordEvent(roleWorld.host, {
        seq: "12",
        kind,
        version: 1,
        at: "2026-01-02T10:00:00.000Z",
        author: { kind: "user", id: "u1" },
        data: {},
      } as unknown as RecordEvent);
      expect(roleWorld.refreshFeatureFlags).toHaveBeenCalledTimes(1);
      expect(roleWorld.setPeopleEvents).toHaveBeenCalledTimes(1);
    }
  });
});

describe("Outgoing draft approvals", () => {
  const outgoingDraft = {
    source: "email",
    kind: "email",
    values: {
      to: "ada@example.com",
      subject: "Weekly update",
      body: "Hello from Neha.",
    },
    binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
  };

  function requestedEvent(version = 2, withDraft = true): RecordEvent {
    return {
      seq: "10",
      kind: "neha.approval.requested",
      version,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "bot", id: "b1" },
      data: {
        approval: "a1",
        run: "r1",
        bot: "b1",
        computer: "c1",
        chat: "h1",
        acting: "u1",
        action: "act1",
        index: 0,
        step: 1,
        call: "call1",
        tool: "run_skill_script",
        arguments: { skill: "email", script: "mail-send.sh", arguments: ["send"] },
        summary: "run_skill_script: email/mail-send.sh",
        reason: "rule",
        ambiguous: false,
        rule: null,
        lasting_scope: null,
        lasting_scope_display: null,
        cwd: null,
        path_style: "posix",
        cautions: [],
        handoff: false,
        expires_at: null,
        ...(withDraft ? { outgoing_draft: outgoingDraft } : {}),
      },
    } as unknown as RecordEvent;
  }

  function decidedEvent(data: Record<string, unknown>, version = 2): RecordEvent {
    return {
      seq: "11",
      kind: "neha.approval.decided",
      version,
      at: "2026-01-02T10:01:00.000Z",
      author: { kind: "user", id: "u1" },
      data: {
        approval: "a1",
        run: "r1",
        allow: true,
        lasting: false,
        user: "u1",
        rule: null,
        ...data,
      },
    } as unknown as RecordEvent;
  }

  function draftHost() {
    const state = emptyChatState();
    const noteApprovalWait = vi.fn();
    const setChatState = ((update: unknown) => {
      if (typeof update === "function") (update as (draft: ChatState) => void)(state);
      else if (update && typeof update === "object") Object.assign(state, update);
    }) as unknown as RecordHost["setChatState"];
    const attention = createAttentionRuntime({
      commands: {} as never,
      epochs: { run: () => 1 } as never,
      chat: state,
      setChatState,
      updateChat: () => undefined,
      updateShell: () => undefined,
      isGroupConversation: () => false,
      lastingAllowed: () => false,
      answerGroupApproval: vi.fn(),
      isFollowing: () => false,
      resumeRun: vi.fn(),
    });
    const host = {
      notifications: { applyEvent: () => false },
      desktop: { notify: vi.fn() },
      automation: { applyEvent: () => false },
      attention,
      accountId: () => "u1",
      chat: state,
      setChatState,
      updateChat: vi.fn(),
      updateShell: vi.fn(),
      rememberAnswerable: vi.fn(),
      forgetAnswerable: vi.fn(),
      isBoardConversation: () => false,
      isGroupConversation: () => false,
      activeId: () => "h1",
      registry: {
        isSubagent: () => false,
        titleOf: () => null,
        noteRun: vi.fn(),
        chatOf: (run: string) => (run === "r1" ? "h1" : undefined),
      },
      background: {
        isBackgroundRun: () => false,
        setBackgroundStatus: vi.fn(),
        holdChatRun: vi.fn(),
      },
      activity: { noteApprovalWait },
      run: {
        isQuiet: () => true,
        isFollowing: () => false,
        followed: () => null,
        followRun: vi.fn(),
        advanceRun: vi.fn(),
        refreshRunPlace: vi.fn(),
      },
      groups: {
        showGroupApproval: vi.fn(),
        answerGroupApproval: vi.fn(),
        expireGroupApproval: vi.fn(),
        refreshGroups: vi.fn(),
      },
      scheduler: { queueRefresh: vi.fn(), queueAttentionRefresh: vi.fn() },
    } as unknown as RecordHost;
    return { host, state, noteApprovalWait };
  }

  it("remembers the action a requested approval waits for", () => {
    const world = draftHost();
    handleRecordEvent(world.host, requestedEvent());
    expect(world.noteApprovalWait).toHaveBeenCalledWith("r1", "act1");
  });

  it("attributes a live 1:1 rule card to its automation run without waiting for a reload", () => {
    const registry = createRunRegistry();
    registry.noteRun("r1", "h1", "b1");
    registry.noteRunContext?.("r1", "automation", false);
    const world = draftHost();
    world.host.registry = registry;

    handleRecordEvent(world.host, requestedEvent());
    expect(world.state.approvals[0]?.review_context).toBe("automation");
  });

  it("does not attribute a live rule card to external content alone", () => {
    const registry = createRunRegistry();
    registry.noteRun("r1", "h1", "b1");
    registry.noteRunContext?.("r1", "user", true);
    const world = draftHost();
    world.host.registry = registry;

    handleRecordEvent(world.host, requestedEvent());
    expect(world.state.approvals[0]?.review_context).toBeUndefined();
  });

  it("folds a version 2 requested draft and freezes the final decided values", () => {
    const world = draftHost();
    handleRecordEvent(world.host, requestedEvent());
    expect(world.state.approvals).toHaveLength(1);
    expect(world.state.approvals[0]?.outgoing_draft).toEqual(outgoingDraft);
    expect(world.state.approvals[0]?.decided_outgoing_draft).toBeUndefined();

    const finalValues = {
      to: "final@example.com",
      subject: "Final subject",
      body: "Final body.",
    };
    handleRecordEvent(world.host, decidedEvent({ outgoing_draft: finalValues }));
    const card = world.state.approvals[0];
    expect(card?.decided).toBe(true);
    expect(card?.outgoing_draft).toEqual(outgoingDraft);
    expect(card?.decided_outgoing_draft).toEqual(finalValues);
    expect(world.state.approvalDecisions.a1?.outgoingDraft).toEqual(finalValues);
    // The decided card no longer waits for attention.
    expect(world.state.pending.a1).toBeUndefined();
  });

  it("keeps the request and original draft readable after an older version 1 decision", () => {
    const world = draftHost();
    handleRecordEvent(world.host, requestedEvent());
    handleRecordEvent(world.host, decidedEvent({ allow: false }, 1));
    const card = world.state.approvals[0];
    expect(card?.decided).toBe(false);
    expect(card?.outgoing_draft).toEqual(outgoingDraft);
    expect(card?.decided_outgoing_draft).toBeUndefined();
  });

  it("keeps a version 1 request without a draft as an ordinary approval", () => {
    const world = draftHost();
    handleRecordEvent(world.host, requestedEvent(1, false));
    expect(world.state.approvals).toHaveLength(1);
    expect(world.state.approvals[0]?.outgoing_draft).toBeUndefined();
    expect(world.state.approvals[0]?.decided_outgoing_draft).toBeUndefined();
  });

  it("preserves the original draft when the request expires without sending", () => {
    const world = draftHost();
    handleRecordEvent(world.host, requestedEvent());
    handleRecordEvent(world.host, {
      seq: "11",
      kind: "neha.approval.expired",
      version: 1,
      at: "2026-01-02T10:01:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { approval: "a1", run: "r1" },
    } as unknown as RecordEvent);
    const card = world.state.approvals[0];
    expect(card?.expired).toBe(true);
    expect(card?.decided).toBeUndefined();
    expect(card?.outgoing_draft).toEqual(outgoingDraft);
    expect(card?.decided_outgoing_draft).toBeUndefined();
  });
});

describe("Space policy events", () => {
  function policyEvent(data: Record<string, unknown>): RecordEvent {
    return {
      seq: "7",
      kind: "neha.space.updated",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { welcome_bot: true, ...data },
    } as unknown as RecordEvent;
  }

  function policyHost() {
    const updateSpacePolicy = vi.fn();
    const applySpacePaused = vi.fn();
    const updateSettings = vi.fn();
    const setPeopleEvents = vi.fn();
    return {
      host: {
        notifications: { applyEvent: () => false },
        desktop: { notify: vi.fn() },
        updateSpacePolicy,
        updateSettings,
        automation: { applySpacePaused },
        setPeopleEvents,
      } as unknown as RecordHost,
      updateSpacePolicy,
      applySpacePaused,
      updateSettings,
      setPeopleEvents,
    };
  }

  it("applies both Space policies from one event without a read", () => {
    const world = policyHost();
    handleRecordEvent(
      world.host,
      policyEvent({ allow_personal_providers: false, automations_paused: true }),
    );
    expect(world.updateSpacePolicy).toHaveBeenCalledWith({
      allowPersonalProviders: false,
      automationsPaused: true,
    });
    expect(world.applySpacePaused).toHaveBeenCalledWith(true);
    expect(world.updateSettings).toHaveBeenCalledWith({
      allowPersonalProviders: false,
      automationsPaused: true,
    });
    expect(world.setPeopleEvents).toHaveBeenCalledTimes(1);
  });

  it("patches only the fields a later Space update names", () => {
    const world = policyHost();
    handleRecordEvent(world.host, policyEvent({ automations_paused: true }));
    expect(world.updateSpacePolicy).toHaveBeenCalledWith({ automationsPaused: true });
    expect(world.applySpacePaused).toHaveBeenCalledWith(true);
    expect(world.updateSettings).toHaveBeenCalledWith({ automationsPaused: true });
  });

  it("refreshes the shared Space reads on a SpaceLimitsUpdated event", () => {
    const world = policyHost();
    handleRecordEvent(world.host, {
      seq: "8",
      kind: "neha.space.limits_updated",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: {
        max_concurrent_runs_per_bot: 4,
        max_concurrent_subagents: null,
        automations_concurrent: null,
      },
    } as unknown as RecordEvent);
    expect(world.setPeopleEvents).toHaveBeenCalledTimes(1);
    expect(world.updateSpacePolicy).not.toHaveBeenCalled();
    expect(world.applySpacePaused).not.toHaveBeenCalled();
  });

  it("folds legacy neha.run.waiting reason 'takeover' as a normalized control_request wait", () => {
    const draft = emptyChatState();
    const rememberAnswerable = vi.fn();
    const holdChatRun = vi.fn();
    const legacyHost = {
      notifications: { applyEvent: () => false },
      desktop: { notify: vi.fn() },
      groupEvents: {},
      automation: { applyEvent: () => false, loadHistory: vi.fn() },
      registry: {
        isSubagent: () => false,
        chatOf: () => "c1",
        noteRun: vi.fn(),
        markSubagent: vi.fn(),
      },
      run: {
        isFollowing: () => false,
        isQuiet: () => false,
      },
      activeId: () => null,
      isBoardConversation: () => false,
      isGroupConversation: () => false,
      setBoardContentEvents: vi.fn(),
      setChatState: (update: unknown) => {
        if (typeof update === "function") {
          (update as (value: ChatState) => void)(draft);
        }
      },
      rememberAnswerable,
      forgetAnswerable: vi.fn(),
      scheduler: { queueAttentionRefresh: vi.fn() },
      background: {
        isBackgroundRun: () => false,
        applyBackground: vi.fn(),
        holdChatRun,
      },
      chat: { activeChat: null },
    } as unknown as RecordHost;

    handleRecordEvent(legacyHost, {
      seq: 10,
      kind: "neha.run.waiting",
      version: 1,
      at: "2026-06-01T00:00:00Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      command: null,
      data: {
        run: "r1",
        reason: "takeover",
        text: "Sign in to continue",
        request: "req-1",
      },
    } as unknown as RecordEvent);

    expect(draft.waits.r1).toEqual({
      reason: "control_request",
      text: "Sign in to continue",
      answer: null,
      request: "req-1",
    });
    expect(rememberAnswerable).toHaveBeenCalledWith("takeovers", "r1", "c1");
    expect(holdChatRun).toHaveBeenCalledWith("c1", "r1", "waiting");
  });

  it("tracks Group root runs vs Thread reply runs across message.added and run.queued", () => {
    const world = messageHost();
    world.host.chat.activeGroup = {
      id: "g1",
      name: "Team",
      owner: "u1",
      created: "2026-01-01T00:00:00.000Z",
      members: [],
      status: "idle",
      active_runs: [],
    };
    world.host.activeId = () => "g1";
    world.host.isGroupConversation = (id) => id === "g1";
    world.host.registry = createRunRegistry();
    world.host.groups = { refreshGroups: vi.fn(async () => {}) } as unknown as RecordHost["groups"];
    world.host.background = {
      isBackgroundRun: () => false,
      applyBackground: vi.fn(),
      holdChatRun: vi.fn(),
    } as unknown as RecordHost["background"];
    world.host.activity = {
      noteStartedAt: vi.fn(),
      noteFile: vi.fn(),
      registerSubagent: vi.fn(),
    } as unknown as RecordHost["activity"];
    world.host.run = {
      isQuiet: () => false,
      isFollowing: () => false,
      keepsRun: () => false,
      refreshRunPlace: vi.fn(async () => {}),
    } as unknown as RecordHost["run"];

    // New Group root message + queued run triggered by that root message.
    handleRecordEvent(world.host, {
      seq: "1",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { chat: "g1", message: "m-root", text: "Root prompt" },
    } as unknown as RecordEvent);
    handleRecordEvent(world.host, {
      seq: "2",
      kind: "neha.run.queued",
      version: 1,
      at: "2026-01-02T10:00:01.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "g1", run: "r-root", bot: "b1", message: "m-root" },
    } as unknown as RecordEvent);

    expect(world.host.registry.threadOf("r-root")).toBe("m-root");
    expect(world.host.registry.isRootRun("r-root")).toBe(true);

    // Follow-up reply inside that Thread + queued run triggered by the reply.
    handleRecordEvent(world.host, {
      seq: "3",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T10:00:02.000Z",
      author: { kind: "user", id: "u1" },
      data: {
        chat: "g1",
        message: "m-reply",
        text: "Follow-up",
        thread_id: "m-root",
        reply_to: "m-root",
      },
    } as unknown as RecordEvent);
    handleRecordEvent(world.host, {
      seq: "4",
      kind: "neha.run.queued",
      version: 1,
      at: "2026-01-02T10:00:03.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "g1", run: "r-reply", bot: "b1", message: "m-reply" },
    } as unknown as RecordEvent);

    expect(world.host.registry.threadOf("r-reply")).toBe("m-root");
    expect(world.host.registry.isRootRun("r-reply")).toBe(false);
    expect(world.host.scheduler.queueRefresh).toHaveBeenCalledTimes(1);
    expect(world.host.scheduler.queueRefresh).toHaveBeenCalledWith({ messages: true });

    handleRecordEvent(world.host, {
      seq: "5",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T10:00:04.000Z",
      author: { kind: "user", id: "u1" },
      data: {
        chat: "g1",
        message: "m-file",
        reply_to: "m-root",
        text: "",
        file: "f1",
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
      },
    });
    expect(world.host.scheduler.queueRefresh).toHaveBeenLastCalledWith({ files: true });
  });
});

describe("Group Thread live message routing", () => {
  function groupHost() {
    const state = emptyChatState();
    state.activeGroup = {
      id: "g1",
      owner: "u1",
      name: "neha-dev",
      created: "2026-01-01T00:00:00Z",
      members: [],
      status: "working",
      active_runs: [],
    };
    state.groups = [state.activeGroup];
    state.messages = [
      {
        id: "m-root",
        chat: "g1",
        author: { kind: "user", id: "u1" },
        acting: null,
        text: "Design this page",
        at: "2026-01-02T11:59:00.000Z",
        seq: "10",
        run: "r-root",
        runs: ["r-root"],
        mentions: ["b1"],
        all_bots: false,
        reply_to: null,
        thread_id: "m-root",
        file: null,
      },
    ];
    const retention = createLiveRetention();
    const runThreads = new Map<string, string>();
    const setChatState = ((update: unknown) => {
      if (typeof update === "function") (update as (draft: ChatState) => void)(state);
      else if (update && typeof update === "object") Object.assign(state, update);
    }) as unknown as RecordHost["setChatState"];
    const host = {
      notifications: { applyEvent: () => false },
      desktop: { notify: vi.fn() },
      automation: { applyEvent: () => false },
      accountId: () => "u1",
      chat: state,
      setChatState,
      updateChat: vi.fn(),
      isBoardConversation: () => false,
      isGroupConversation: (id: string) => id === "g1",
      readsConversation: (id: string) => id === "g1",
      activeId: () => "g1",
      registry: {
        noteRun: vi.fn(),
        noteSubagent: vi.fn(),
        threadOf: (run: string) => runThreads.get(run),
        setThread: (run: string, thread: string) => {
          runThreads.set(run, thread);
        },
      },
      activity: { noteStartedAt: vi.fn(), noteFile: vi.fn(), registerSubagent: vi.fn() },
      background: {
        isBackgroundRun: () => false,
        applyBackground: vi.fn(),
        holdChatRun: vi.fn(),
      },
      groups: { refreshGroups: vi.fn() },
      run: { isQuiet: () => false, isFollowing: () => false, keepsRun: () => false },
      retention,
      scheduler: { queueRefresh: vi.fn() },
    } as unknown as RecordHost;
    return { host, state, retention, runThreads };
  }

  it("keeps ProcessEvent wake Thread replies out of the Group root stream", () => {
    const world = groupHost();

    // 1) ProcessEvent wake Run queued for the existing Thread.
    handleRecordEvent(world.host, {
      seq: "20",
      kind: "neha.run.queued",
      version: 1,
      at: "2026-01-02T13:13:00.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        run: "r-wake",
        chat: "g1",
        bot: "b1",
        message: "m-root",
        origin: "process_event",
        input: "[neha-wake] thread=m-root\n[background process s1]\nExited.",
      },
    } as unknown as RecordEvent);
    expect(world.runThreads.get("r-wake")).toBe("m-root");

    // 2) Bot sends a file Message in that wake Run with authoritative thread_id.
    handleRecordEvent(world.host, {
      seq: "21",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T13:13:05.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        chat: "g1",
        message: "m-wake-file",
        text: "",
        file: "f-v3",
        run: "r-wake",
        reply_to: null,
        thread_id: "m-root",
      },
    } as unknown as RecordEvent);

    // 3) Against an older Space (no thread_id and unknown Run ID), a Run-scoped
    // Bot Message still does not leak into the Group root retention list.
    handleRecordEvent(world.host, {
      seq: "22",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T13:25:00.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        chat: "g1",
        message: "m-legacy-wake",
        text: "v4 ready",
        file: null,
        run: "r-unknown-wake",
        reply_to: null,
      },
    } as unknown as RecordEvent);

    // 4) A genuine new Group root Message (thread_id === message) is retained.
    handleRecordEvent(world.host, {
      seq: "23",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T13:30:00.000Z",
      author: { kind: "user", id: "u1" },
      data: {
        chat: "g1",
        message: "m-new-root",
        text: "New topic",
        file: null,
        run: null,
        runs: [],
        reply_to: null,
        thread_id: "m-new-root",
      },
    } as unknown as RecordEvent);

    const retained = world.retention.withCards("g1", []);
    expect(retained.map((m) => m.id)).toEqual(["m-new-root"]);
    expect(world.state.groupMessageVersion).toBe(3);
  });

  it("does not pollute thread/root registries for unattributed Bot replies in an inactive Group", () => {
    const world = groupHost();
    world.state.activeGroup = null;
    const registry = createRunRegistry();
    world.host.registry = registry;

    handleRecordEvent(world.host, {
      seq: "30",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T14:00:00.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        chat: "g1",
        message: "m-bg-reply",
        text: "Finished in background",
        file: null,
        run: "r-bg",
        reply_to: null,
      },
    } as unknown as RecordEvent);

    expect(registry.threadOf("r-bg")).toBeUndefined();
    expect(registry.isRootRun("r-bg")).toBe(false);
    expect(registry.threadOfMessage("m-bg-reply")).toBeUndefined();
  });

  it("marks rootRuns only for origin 'user' (not process_event, subagent_delivery, or board_task)", () => {
    const world = groupHost();
    const registry = createRunRegistry();
    world.host.registry = registry;

    const cases: Array<{ run: string; origin?: string; expectRoot: boolean }> = [
      { run: "r-user", origin: "user", expectRoot: true },
      { run: "r-default", expectRoot: true },
      { run: "r-wake", origin: "process_event", expectRoot: false },
      { run: "r-sub", origin: "subagent_delivery", expectRoot: false },
      { run: "r-task", origin: "board_task", expectRoot: false },
    ];
    for (const [idx, item] of cases.entries()) {
      const data: Record<string, unknown> = {
        chat: "g1",
        run: item.run,
        bot: "b1",
        message: "m-root",
        thread_id: "m-root",
      };
      if (item.origin !== undefined) data.origin = item.origin;
      handleRecordEvent(world.host, {
        seq: String(40 + idx),
        kind: "neha.run.queued",
        version: 1,
        at: "2026-01-02T14:10:00.000Z",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        data,
      } as unknown as RecordEvent);
      expect(registry.threadOf(item.run)).toBe("m-root");
      expect(registry.isRootRun(item.run)).toBe(item.expectRoot);
      expect(registry.originOf?.(item.run)).toBe(item.origin ?? "user");
    }
  });

  it("defaults a queued Run's origin to user, or subagent when the event names one", () => {
    const world = groupHost();
    const registry = createRunRegistry();
    world.host.registry = registry;

    handleRecordEvent(world.host, {
      seq: "60",
      kind: "neha.run.queued",
      version: 1,
      at: "2026-01-02T14:12:00.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        chat: "g1",
        run: "r-default-user",
        bot: "b1",
        message: "m-root",
        thread_id: "m-root",
      },
    } as unknown as RecordEvent);
    expect(registry.originOf?.("r-default-user")).toBe("user");
    expect(registry.isSubagent("r-default-user")).toBe(false);

    handleRecordEvent(world.host, {
      seq: "61",
      kind: "neha.run.queued",
      version: 1,
      at: "2026-01-02T14:12:01.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        chat: "g1",
        run: "r-default-sub",
        bot: "b1",
        message: "m-root",
        thread_id: "m-root",
        subagent: "s1",
      },
    } as unknown as RecordEvent);
    expect(registry.originOf?.("r-default-sub")).toBe("subagent");
    expect(registry.isSubagent("r-default-sub")).toBe(true);
  });

  it("tracks standalone Board run threads and stamps VaultRequest.thread on live neha.vault.requested", () => {
    const world = groupHost();
    const registry = createRunRegistry();
    const notedRequests: unknown[] = [];
    world.host.registry = registry;
    world.host.isGroupConversation = () => false;
    world.host.isBoardConversation = (id: string) => id === "board1";
    world.host.setBoardContentEvents = vi.fn();
    world.host.setVaultEvents = vi.fn();
    world.host.rememberAnswerable = vi.fn();
    world.host.vault = {
      noteVaultRequest: (request: unknown) => notedRequests.push(request),
      applyRequestEvents: vi.fn(),
    } as unknown as RecordHost["vault"];

    handleRecordEvent(world.host, {
      seq: "50",
      kind: "neha.run.queued",
      version: 1,
      at: "2026-01-02T15:00:00.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        chat: "board1",
        run: "r-board",
        bot: "b1",
        message: "m-task-root",
        origin: "board_task",
      },
    } as unknown as RecordEvent);
    expect(registry.threadOf("r-board")).toBe("m-task-root");
    expect(registry.isRootRun("r-board")).toBe(false);

    handleRecordEvent(world.host, {
      seq: "51",
      kind: "neha.vault.requested",
      version: 1,
      at: "2026-01-02T15:00:05.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        request: "vr1",
        run: "r-board",
        chat: "board1",
        bot: "b1",
        kind: "secret",
        name: "api-key",
        label: "API key",
        purpose: "Call API",
      },
    } as unknown as RecordEvent);

    expect(notedRequests).toHaveLength(1);
    expect((notedRequests[0] as { thread?: string }).thread).toBe("m-task-root");
  });

  it("marks external taint on succeeded space_read_context Page reads and ignores Thread reads or failed reads", () => {
    const registry = createRunRegistry();
    const world = actionHost();
    world.host.registry = registry;
    registry.noteRunContext?.("r1", "process_event", false);

    // Reading a Task Thread via space_read_context (no `page` arg) does not taint.
    handleRecordEvent(
      world.host,
      actionStartedEvent({
        run: "r1",
        action: "a-thread",
        tool: "space_read_context",
        arguments: { board: "b1", thread: "t1" },
      }),
    );
    handleRecordEvent(world.host, {
      seq: "7",
      kind: "neha.action.finished",
      version: 1,
      at: "2026-01-02T10:00:01.000Z",
      author: { kind: "bot", id: "b1" },
      data: {
        run: "r1",
        step: 2,
        action: "a-thread",
        tool: "space_read_context",
        status: "succeeded",
      },
    } as unknown as RecordEvent);
    expect(registry.reviewContextOf?.("r1")).toBe("process_wake");

    // Failed Page read does not taint.
    handleRecordEvent(
      world.host,
      actionStartedEvent({
        run: "r1",
        action: "a-page-fail",
        tool: "space_read_context",
        arguments: { page: "p1" },
      }),
    );
    handleRecordEvent(world.host, {
      seq: "8",
      kind: "neha.action.finished",
      version: 1,
      at: "2026-01-02T10:00:02.000Z",
      author: { kind: "bot", id: "b1" },
      data: {
        run: "r1",
        step: 2,
        action: "a-page-fail",
        tool: "space_read_context",
        status: "failed",
      },
    } as unknown as RecordEvent);
    expect(registry.reviewContextOf?.("r1")).toBe("process_wake");

    // Succeeded Page read taints the Run externally.
    handleRecordEvent(
      world.host,
      actionStartedEvent({
        run: "r1",
        action: "a-page-ok",
        tool: "space_read_context",
        arguments: { page: "p1" },
      }),
    );
    handleRecordEvent(world.host, {
      seq: "9",
      kind: "neha.action.finished",
      version: 1,
      at: "2026-01-02T10:00:03.000Z",
      author: { kind: "bot", id: "b1" },
      data: {
        run: "r1",
        step: 2,
        action: "a-page-ok",
        tool: "space_read_context",
        status: "succeeded",
      },
    } as unknown as RecordEvent);
    expect(registry.reviewContextOf?.("r1")).toBe("process_wake_external");
  });

  it("queues an attention refresh on neha.group.archived for both archive and unarchive", () => {
    const queueAttentionRefresh = vi.fn();
    let groups = [
      {
        id: "g1",
        owner: "u1",
        name: "Crew",
        created: "2026-01-01T00:00:00Z",
        members: [],
        status: "idle" as const,
        active_runs: [],
        archived: false,
      },
    ];
    const stub = {
      notifications: { applyEvent: () => false },
      desktop: { notify: vi.fn() },
      groupEvents: {
        read: () => ({ groups, activeGroup: groups[0] ?? null }),
        write: (next: typeof groups) => {
          groups = next;
        },
        refreshGroups: vi.fn(),
        forgetGroup: vi.fn(),
        backToList: vi.fn(),
        accountId: () => "u1",
        taskChanged: vi.fn(),
        boardChanged: vi.fn(),
      },
      scheduler: { queueAttentionRefresh },
    } as unknown as RecordHost;

    handleRecordEvent(stub, {
      seq: "10",
      kind: "neha.group.archived",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { group: "g1", archived: true },
    } as unknown as RecordEvent);
    expect(groups[0]?.archived).toBe(true);
    expect(queueAttentionRefresh).toHaveBeenCalledTimes(1);

    handleRecordEvent(stub, {
      seq: "11",
      kind: "neha.group.archived",
      version: 1,
      at: "2026-01-02T10:01:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { group: "g1", archived: false },
    } as unknown as RecordEvent);
    expect(groups[0]?.archived).toBe(false);
    expect(queueAttentionRefresh).toHaveBeenCalledTimes(2);
  });

  it("bumps boardContentEvents once per non-quiet Board run transition and skips quiet runs", () => {
    const queueAttentionRefresh = vi.fn();
    let boardContentEvents = 0;
    const registry = createRunRegistry();
    const quietRuns = new Set<string>();
    const stub = {
      notifications: { applyEvent: () => false },
      desktop: { notify: vi.fn() },
      groupEvents: {},
      automation: { applyEvent: () => false, loadHistory: vi.fn() },
      registry,
      background: {
        isBackgroundRun: () => false,
        applyBackground: vi.fn(),
        holdChatRun: vi.fn(),
      },
      run: {
        isFollowing: () => false,
        isSettled: () => false,
        isQuiet: (run: string) => quietRuns.has(run),
        noteQuiet: (run: string) => quietRuns.add(run),
        settle: vi.fn(),
        keepsRun: () => false,
        refreshRunPlace: vi.fn(),
        settleChat: vi.fn(),
        unquiet: (run: string) => quietRuns.delete(run),
        followed: () => null,
      },
      runUsage: {
        adopt: () => ({ usage: null, adopted: false }),
      },
      groups: { reconcileGroupAudience: vi.fn(), refreshGroups: vi.fn() },
      activity: {
        registerSubagent: vi.fn(),
        noteSubagentStatus: vi.fn(),
        noteStartedAt: vi.fn(),
        forgetRunIntents: vi.fn(),
        forgetRunProcessLabels: vi.fn(),
      },
      chat: { ...emptyChatState(), computers: [] },
      computers: {
        takeSshAction: () => false,
        showsSshComputer: () => false,
        refreshOpenComputers: vi.fn(),
      },
      isGroupConversation: () => false,
      isBoardConversation: (id: string) => id === "board-1",
      activeId: () => null,
      accountId: () => "u1",
      setChatState: vi.fn(),
      setBoardContentEvents: (update: (count: number) => number) => {
        boardContentEvents = update(boardContentEvents);
      },
      rememberAnswerable: vi.fn(),
      forgetAnswerable: vi.fn(),
      resumeScreenWait: vi.fn(),
      scheduler: { queueRefresh: vi.fn(), queueAttentionRefresh },
    } as unknown as RecordHost;

    const fire = (kind: RecordEvent["kind"], data: Record<string, unknown>, seq: string) => {
      handleRecordEvent(stub, {
        seq,
        kind,
        version: 1,
        at: "2026-06-01T00:00:00.000Z",
        author: { kind: "bot", id: "b1" },
        data,
      } as unknown as RecordEvent);
    };

    fire("neha.run.queued", { run: "br-1", chat: "board-1", bot: "b1" }, "1");
    expect(boardContentEvents).toBe(1);
    fire("neha.run.started", { run: "br-1", chat: "board-1", bot: "b1" }, "2");
    expect(boardContentEvents).toBe(2);
    fire("neha.run.waiting", { run: "br-1", reason: "control" }, "3");
    expect(boardContentEvents).toBe(3);
    fire("neha.run.resumed", { run: "br-1" }, "4");
    expect(boardContentEvents).toBe(4);
    expect(queueAttentionRefresh).toHaveBeenCalledTimes(1);
    fire("neha.run.waiting", { run: "br-1", reason: "control_request", answer: "not_now" }, "41");
    expect(boardContentEvents).toBe(5);
    expect(queueAttentionRefresh).toHaveBeenCalledTimes(2);
    fire("neha.run.finished", { run: "br-1", status: "succeeded", error: null }, "5");
    expect(boardContentEvents).toBe(6);
    expect(queueAttentionRefresh).toHaveBeenCalledTimes(3);

    // Quiet Watcher checks must not trigger Board content refreshes.
    fire("neha.run.queued", { run: "br-quiet", chat: "board-1", bot: "b1", quiet: true }, "6");
    fire("neha.run.started", { run: "br-quiet", chat: "board-1", bot: "b1" }, "7");
    fire("neha.run.finished", { run: "br-quiet", status: "succeeded", error: null }, "8");
    expect(boardContentEvents).toBe(6);
    expect(queueAttentionRefresh).toHaveBeenCalledTimes(3);
  });
});

describe("Summon attention refreshes", () => {
  function summonHost() {
    const world = messageHost();
    const queueAttentionRefresh = vi.fn();
    world.host.scheduler = {
      queueRefresh: world.host.scheduler.queueRefresh,
      queueAttentionRefresh,
    } as unknown as RecordHost["scheduler"];
    return { ...world, queueAttentionRefresh };
  }

  function summonItem(conversation: string) {
    return {
      summon: "s1",
      message: "m-s1",
      conversation,
      conversation_kind: "chat" as const,
      bot: "b1",
      run: "r1",
      kind: "decision" as const,
      reason: "Needs input",
      waiting_on: "u1",
      created_at: "2026-01-02T10:00:00.000Z",
      seq: "1",
    };
  }

  it("queues an attention refresh when a summon is added or dismissed", () => {
    const world = summonHost();
    handleRecordEvent(world.host, {
      seq: "1",
      kind: "neha.summon.added",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        summon: "s1",
        message: "m-s1",
        chat: "h1",
        bot: "b1",
        run: "r1",
        acting: "u1",
        kind: "decision",
        reason: "Needs input",
        users: ["u1"],
        tasks: [],
      },
    } as unknown as RecordEvent);
    expect(world.queueAttentionRefresh).toHaveBeenCalledTimes(1);

    handleRecordEvent(world.host, {
      seq: "2",
      kind: "neha.summon.dismissed",
      version: 1,
      at: "2026-01-02T10:00:01.000Z",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: { summon: "s1", user: "u1", chat: "h1" },
    } as unknown as RecordEvent);
    expect(world.queueAttentionRefresh).toHaveBeenCalledTimes(2);
    expect(world.host.desktop.notify).toHaveBeenCalledTimes(2);
  });

  it("ignores another member's dismissal and only handles the current account's own", () => {
    const world = summonHost();
    world.host.chat.attentionSummons = [summonItem("h1")];

    handleRecordEvent(world.host, {
      seq: "2",
      kind: "neha.summon.dismissed",
      version: 1,
      at: "2026-01-02T10:00:01.000Z",
      author: { kind: "user", id: "u2" },
      acting: "u2",
      data: { summon: "s1", user: "u2", chat: "h1" },
    } as unknown as RecordEvent);
    expect(world.host.chat.handledSummons["m-s1"]).toBeUndefined();
    expect(world.queueAttentionRefresh).not.toHaveBeenCalled();

    handleRecordEvent(world.host, {
      seq: "3",
      kind: "neha.summon.dismissed",
      version: 1,
      at: "2026-01-02T10:00:02.000Z",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: { summon: "s1", user: "u1", chat: "h1" },
    } as unknown as RecordEvent);
    expect(world.host.chat.handledSummons["m-s1"]).toBe(true);
    expect(world.queueAttentionRefresh).toHaveBeenCalledTimes(1);
  });

  it("ignores a dismissal with no user before the account is known", () => {
    const world = summonHost();
    world.host.chat.attentionSummons = [summonItem("h1")];
    world.host.accountId = () => null;

    handleRecordEvent(world.host, {
      seq: "2",
      kind: "neha.summon.dismissed",
      version: 1,
      at: "2026-01-02T10:00:01.000Z",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: { summon: "s1", chat: "h1" },
    } as unknown as RecordEvent);
    expect(world.host.chat.handledSummons["m-s1"]).toBeUndefined();
    expect(world.queueAttentionRefresh).not.toHaveBeenCalled();
  });

  it("queues an attention refresh for a Message in a Conversation with an active summon", () => {
    const world = summonHost();
    world.host.chat.attentionSummons = [summonItem("h1")];

    handleRecordEvent(world.host, {
      seq: "3",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T10:00:02.000Z",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: { chat: "h1", message: "m-reply", text: "Done", reply_to: "m-s1" },
    } as unknown as RecordEvent);

    expect(world.queueAttentionRefresh).toHaveBeenCalledTimes(1);
  });

  it("queues an attention refresh for a Board Message in a Conversation with an active summon", () => {
    const world = summonHost();
    world.host.chat.attentionSummons = [summonItem("bd1")];
    world.host.isBoardConversation = (id: string) => id === "bd1";
    world.host.setBoardContentEvents = vi.fn();

    handleRecordEvent(world.host, {
      seq: "4",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T10:00:03.000Z",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: { chat: "bd1", message: "m-board", text: "Board note" },
    } as unknown as RecordEvent);

    expect(world.queueAttentionRefresh).toHaveBeenCalledTimes(1);
  });

  it("does not queue an attention refresh for a Message in an unrelated Conversation", () => {
    const world = summonHost();
    world.host.chat.attentionSummons = [summonItem("h2")];

    handleRecordEvent(world.host, {
      seq: "5",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-02T10:00:04.000Z",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: { chat: "h1", message: "m-other", text: "Elsewhere" },
    } as unknown as RecordEvent);

    expect(world.queueAttentionRefresh).not.toHaveBeenCalled();
  });
  it("queues an attention refresh for mute changes, approval requests, and Vault events", () => {
    const world = summonHost();
    world.host.setVaultEvents = vi.fn();
    world.host.vault = { refreshVault: vi.fn() } as unknown as RecordHost["vault"];
    world.host.notifications.applyEvent = () => true;
    handleRecordEvent(world.host, {
      seq: "6",
      kind: "neha.notification.muted",
      version: 1,
      at: "2026-01-02T10:00:05.000Z",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: { user: "u1", scope: { kind: "group", group: "g1" }, muted: true },
    } as unknown as RecordEvent);
    expect(world.queueAttentionRefresh).toHaveBeenCalledTimes(1);

    world.host.notifications.applyEvent = () => false;
    handleRecordEvent(world.host, {
      seq: "7",
      kind: "neha.approval.requested",
      version: 1,
      at: "2026-01-02T10:00:06.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {},
    } as unknown as RecordEvent);
    expect(world.queueAttentionRefresh).toHaveBeenCalledTimes(2);

    handleRecordEvent(world.host, {
      seq: "8",
      kind: "neha.vault.removed",
      version: 1,
      at: "2026-01-02T10:00:07.000Z",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: { entry: "e1" },
    } as unknown as RecordEvent);
    expect(world.queueAttentionRefresh).toHaveBeenCalledTimes(3);
  });
});

describe("work progress events", () => {
  function workPlanHost(active = "h1") {
    const store = createWorkPlanStore();
    const noteActing = vi.fn();
    const settleRacedWait = vi.fn();
    const markDirty = vi.fn();
    const setRunEvents = vi.fn();
    const stub = {
      notifications: { applyEvent: () => false },
      desktop: { notify: vi.fn() },
      automation: { applyEvent: () => false },
      accountId: () => "u1",
      activeId: () => active,
      isBoardConversation: () => false,
      cache: { markDirty },
      registry: {
        isSubagent: (run: string) => run === "r-sub",
        chatOf: (run: string) => (run === "r1" ? "h1" : run === "r2" ? "h2" : "g1"),
        noteActing,
      },
      run: {
        isQuiet: (run: string) => run === "r-quiet",
        settleRacedWait,
      },
      workPlans: store,
      setRunEvents,
    } as unknown as RecordHost;
    return { host: stub, store, noteActing, settleRacedWait, markDirty, setRunEvents };
  }

  function workPlanEvent(
    data: Record<string, unknown>,
    options: {
      seq?: string;
      author?: { kind: "bot" | "user"; id: string };
      acting?: string | null;
    } = {},
  ): RecordEvent {
    const author = options.author ?? { kind: "bot", id: "b1" };
    return {
      seq: options.seq ?? "10",
      kind: "neha.work_plan.updated",
      version: 1,
      at: "2026-01-02T10:00:00.000Z",
      author,
      acting: options.acting === undefined ? "u1" : options.acting,
      data: { chat: "h1", ...data },
    } as unknown as RecordEvent;
  }

  it("applies work plan updates to the shared store and clears a surface with an empty list", () => {
    const world = workPlanHost();
    handleRecordEvent(
      world.host,
      workPlanEvent({
        run: "r1",
        entries: [{ title: "Ship the fix", state: "doing", note: "tests green" }],
      }),
    );
    flush();
    expect(world.store.summaryOf("h1", null)).toMatchObject({
      done: 0,
      total: 1,
      doing_count: 1,
      current_title: "Ship the fix",
    });
    expect(world.store.planOf("h1", null)?.entries).toEqual([
      { title: "Ship the fix", state: "doing", note: "tests green" },
    ]);
    expect(world.store.updatesOf("h1", null)).toHaveLength(1);
    expect(world.noteActing).toHaveBeenCalledWith("r1", "u1");
    expect(world.settleRacedWait).toHaveBeenCalledWith("r1");
    expect(world.setRunEvents).toHaveBeenCalled();

    // A surface in another, inactive Chat still lands in the store and marks
    // that Chat's cache dirty.
    handleRecordEvent(
      world.host,
      workPlanEvent(
        { chat: "h2", run: "r2", entries: [{ title: "Other work", state: "pending" }] },
        { seq: "11" },
      ),
    );
    flush();
    expect(world.store.summaryOf("h2", null)).toMatchObject({ done: 0, total: 1 });
    expect(world.markDirty).toHaveBeenCalledWith("h2");
    expect(world.store.summaryOf("h1", null)?.total).toBe(1);

    // A surface clear with no Run drops only that surface's progress.
    handleRecordEvent(
      world.host,
      workPlanEvent(
        { entries: [] },
        { seq: "12", author: { kind: "user", id: "u1" }, acting: null },
      ),
    );
    flush();
    expect(world.store.summaryOf("h1", null)).toBeNull();
    expect(world.store.planOf("h1", null)).toBeNull();
    expect(world.store.hasSurface("h1", null)).toBe(true);
    expect(world.store.summaryOf("h2", null)?.total).toBe(1);
  });

  it("keeps Group Thread surfaces separate and skips Subagent and quiet Runs", () => {
    const world = workPlanHost("g1");
    handleRecordEvent(
      world.host,
      workPlanEvent(
        { chat: "g1", thread: "tA", run: "r1", entries: [{ title: "Thread A", state: "doing" }] },
        { seq: "10" },
      ),
    );
    handleRecordEvent(
      world.host,
      workPlanEvent(
        { chat: "g1", thread: "tB", run: "r2", entries: [{ title: "Thread B", state: "doing" }] },
        { seq: "11" },
      ),
    );
    flush();
    expect(world.store.planOf("g1", "tA")?.entries).toEqual([
      { title: "Thread A", state: "doing" },
    ]);
    expect(world.store.planOf("g1", "tB")?.entries).toEqual([
      { title: "Thread B", state: "doing" },
    ]);
    expect(world.settleRacedWait).toHaveBeenCalledWith("r1");
    expect(world.settleRacedWait).toHaveBeenCalledWith("r2");

    // A human clear of Thread A drops only Thread A's progress.
    handleRecordEvent(
      world.host,
      workPlanEvent(
        { chat: "g1", thread: "tA", entries: [] },
        { seq: "12", author: { kind: "user", id: "u1" }, acting: null },
      ),
    );
    flush();
    expect(world.store.summaryOf("g1", "tA")).toBeNull();
    expect(world.store.planOf("g1", "tB")?.entries).toEqual([
      { title: "Thread B", state: "doing" },
    ]);

    // Subagent and quiet Runs settle a raced wait but never write the store.
    handleRecordEvent(
      world.host,
      workPlanEvent(
        {
          chat: "g1",
          thread: "tB",
          run: "r-sub",
          entries: [{ title: "Subagent work", state: "done" }],
        },
        { seq: "13" },
      ),
    );
    handleRecordEvent(
      world.host,
      workPlanEvent(
        {
          chat: "g1",
          thread: "tB",
          run: "r-quiet",
          entries: [{ title: "Quiet work", state: "done" }],
        },
        { seq: "14" },
      ),
    );
    flush();
    expect(world.store.planOf("g1", "tB")?.entries).toEqual([
      { title: "Thread B", state: "doing" },
    ]);
    expect(world.store.updatesOf("g1", "tB")).toHaveLength(1);
    expect(world.settleRacedWait).toHaveBeenCalledWith("r-sub");
    expect(world.settleRacedWait).toHaveBeenCalledWith("r-quiet");
    expect(world.store.hasSurface("g1", null)).toBe(false);
  });

  it("ignores legacy neha.run.planned without changing work progress", () => {
    const world = workPlanHost();
    handleRecordEvent(
      world.host,
      workPlanEvent({ run: "r1", entries: [{ title: "Current", state: "doing" }] }),
    );
    flush();
    const beforeSummary = world.store.summaryOf("h1", null);
    const beforePlan = world.store.planOf("h1", null);
    const beforeUpdates = world.store.updatesOf("h1", null);

    const legacyPlan = (data: Record<string, unknown>, seq: string): RecordEvent =>
      ({
        seq,
        kind: "neha.run.planned",
        version: 1,
        at: "2026-01-02T10:01:00.000Z",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        data,
      }) as unknown as RecordEvent;

    handleRecordEvent(
      world.host,
      legacyPlan({ chat: "h1", run: "r1", entries: [{ title: "Legacy", state: "done" }] }, "11"),
    );
    handleRecordEvent(
      world.host,
      legacyPlan({ chat: "h2", run: "r2", entries: [{ title: "Legacy", state: "done" }] }, "12"),
    );
    flush();

    expect(world.store.summaryOf("h1", null)).toEqual(beforeSummary);
    expect(world.store.planOf("h1", null)).toEqual(beforePlan);
    expect(world.store.updatesOf("h1", null)).toEqual(beforeUpdates);
    expect(world.store.hasSurface("h2", null)).toBe(false);
  });
});
