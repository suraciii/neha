import { describe, expect, it, vi } from "vitest";
import type { Bot, RecordEvent } from "@/shared/api";
import { handleRecordEvent } from "./recordFold";
import type { RecordHost } from "./recordHost";
import type { ChatState } from "./store";

function bot(description: string): Bot {
  return {
    id: "b1",
    owner: "u1",
    name: "Scout",
    description,
  } as unknown as Bot;
}

function host(known: Bot) {
  const updateChat = vi.fn((patch: Partial<ChatState>) => patch);
  const refreshBots = vi.fn(() => Promise.resolve());
  const refreshRules = vi.fn();
  const setRuleEvents = vi.fn();
  const refreshApprovalPreferences = vi.fn();
  const stub = {
    notifications: { applyEvent: () => false },
    desktop: { notify: vi.fn() },
    bots: { refreshBots },
    botPage: { reloadPageBot: vi.fn(), refreshRules },
    computers: { refreshComputers: vi.fn() },
    scheduler: { queueAttentionRefresh: vi.fn() },
    chat: { bots: [known], activeBot: known, pageBot: known },
    pageBotId: () => null,
    updateChat,
    setRuleEvents,
    refreshApprovalPreferences,
  } as unknown as RecordHost;
  return {
    host: stub,
    updateChat,
    refreshBots,
    refreshRules,
    setRuleEvents,
    refreshApprovalPreferences,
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
  const rememberActionIntent = vi.fn();
  const cachedActionIntent = vi.fn(() => null);
  const forgetActionIntent = vi.fn();
  const forgetRunIntents = vi.fn();
  const stub = {
    notifications: { applyEvent: () => false },
    desktop: { notify: vi.fn() },
    groupEvents: {},
    standingWork: { applyEvent: () => false },
    run: { keepsRun: () => true, settleRacedWait: vi.fn() },
    activity: {
      startAction,
      finishAction: vi.fn(),
      finishStoppedAction: vi.fn(),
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
    expect(world.startAction).toHaveBeenCalledWith("r1", 2, "a1", "screen_act", null, "c1", {
      kind: "click",
      point: { x: 12, y: 34 },
    });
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
    expect(world.startAction).toHaveBeenCalledWith("r1", 2, "a1", "screen_act", null, "c1", {
      kind: "secret",
    });
    const serialized = JSON.stringify(world.startAction.mock.calls);
    expect(serialized).not.toContain("amazon-login");
    expect(serialized).not.toContain("password");
  });

  it("derives a screenshot intent and leaves other tools without one", () => {
    const shot = actionHost();
    handleRecordEvent(shot.host, actionStartedEvent({ tool: "screenshot", arguments: {} }));
    expect(shot.startAction).toHaveBeenCalledWith("r1", 2, "a1", "screenshot", null, "c1", {
      kind: "screenshot",
    });

    const shell = actionHost();
    handleRecordEvent(
      shell.host,
      actionStartedEvent({ tool: "shell", arguments: { command: "ls" } }),
    );
    expect(shell.startAction).toHaveBeenCalledWith("r1", 2, "a1", "shell", null, "c1", null);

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
    );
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
});
