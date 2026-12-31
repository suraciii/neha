import { createRoot, createStore, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Chat,
  Commands,
  Group,
  Message,
  RecordEvent,
  RunView,
  SubscriptionHandlers,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { createChatRuntime } from "./runtime";
import { type ChatState, emptyChatState, reconcileChatRuns } from "./store";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const at = "2026-01-01T00:00:00.000Z";
const disposers: (() => void)[] = [];
const originalOnLine = Object.getOwnPropertyDescriptor(navigator, "onLine");

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.useRealTimers();
  vi.restoreAllMocks();
  if (originalOnLine) Object.defineProperty(navigator, "onLine", originalOnLine);
  else Reflect.deleteProperty(navigator, "onLine");
});

function setOnline(online: boolean): void {
  Object.defineProperty(navigator, "onLine", {
    configurable: true,
    get: () => online,
  });
}

async function settle(check: () => void): Promise<void> {
  for (let step = 0; step < 40; step += 1) {
    try {
      check();
      return;
    } catch (error) {
      if (step === 39) throw error;
      await vi.advanceTimersByTimeAsync(step < 4 ? 0 : 25);
      flush();
    }
  }
}

function event(kind: RecordEvent["kind"], data: Record<string, unknown>, seq = "2"): RecordEvent {
  return {
    seq,
    kind,
    version: 1,
    at,
    author: { kind: "bot", id: "b1" },
    data,
  } as unknown as RecordEvent;
}

function chat(id: string, overrides: Partial<Chat> = {}): Chat {
  return {
    id,
    owner: "u1",
    bot: "b1",
    status: "idle",
    active_run: null,
    plan: null,
    ...overrides,
  } as Chat;
}

function group(id: string, overrides: Partial<Group> = {}): Group {
  return {
    id,
    owner: "u1",
    name: id,
    created: at,
    members: [],
    status: "idle",
    active_runs: [],
    ...overrides,
  } as Group;
}

function runView(run: string, chatId: string, overrides: Partial<RunView> = {}): RunView {
  return {
    id: run,
    chat: chatId,
    bot: "b1",
    acting: "u1",
    command: "c1",
    origin: "user",
    quiet: false,
    message: "m1",
    delivered: true,
    seq: "1",
    status: "running",
    reply: null,
    usage: null,
    usage_seq: "1",
    error: null,
    approval: null,
    vault_request: null,
    question: null,
    cwd: null,
    once_grant: null,
    steps: [],
    actions: [],
    plan: [],
    ...overrides,
  } as unknown as RunView;
}

type CommandHandler = unknown | ((args: unknown) => unknown);

function commandOf(handlers: Record<string, CommandHandler>) {
  return vi.fn(async (name: string, args?: unknown) => {
    if (name === "notification_list") return { mutes: [] };
    if (name === "presence_report") return {};
    if (name === "read_state_list") return { conversations: [], threads: [] };
    if (Object.hasOwn(handlers, name)) {
      const value = handlers[name];
      return typeof value === "function" ? (value as (args: unknown) => unknown)(args) : value;
    }
    throw new Error(`unexpected command ${name}`);
  });
}

function runtimeWith(
  command: ReturnType<typeof commandOf>,
  options: { state?: Partial<ChatState>; connected?: boolean } = {},
) {
  let handlers = {} as SubscriptionHandlers;
  let connected = options.connected ?? true;
  const connectionListeners = new Set<(connected: boolean) => void>();
  const commands = {
    command,
    subscribe: vi.fn(async (value: SubscriptionHandlers) => {
      handlers = value;
    }),
    supportsAutomations: () => true,
    isConnected: () => connected,
    addConnectionListener: (listener: (connected: boolean) => void) => {
      connectionListeners.add(listener);
      return () => {
        connectionListeners.delete(listener);
      };
    },
    connectionRevision: () => 1,
    reconnectNow: vi.fn(),
  } as unknown as Commands;
  const setConnected = (next: boolean) => {
    if (connected === next) return;
    connected = next;
    for (const listener of [...connectionListeners]) listener(next);
  };
  const [chatState, setChatState] = createStore({ ...emptyChatState(), ...options.state });
  const updateShell = vi.fn();
  let value!: ReturnType<typeof createChatRuntime>;
  let record!: ReturnType<typeof createRecordFeed>;
  const dispose = createRoot((end) => {
    value = createChatRuntime({
      account: () => account,
      adoptVaultEntries: vi.fn(),
      chatState,
      commands,
      errorText: () => null,
      isMobile: () => false,
      providers: () => [],
      readComputers: async () => [],
      remember: vi.fn(),
      screenOf: () => ({ chat: null }),
      setChatState,
      setLibraryEvents: vi.fn(),
      setPeopleEvents: vi.fn(),
      setProviderEvents: vi.fn(),
      setComputerEvents: vi.fn(),
      setTaskEvents: vi.fn(),
      setBoardEvents: vi.fn(),
      setBoardContentEvents: vi.fn(),
      isBoardConversation: () => false,
      setView: vi.fn(),
      settingsOpen: () => false,
      searchOpen: () => false,
      updateChat: (patch: Partial<ChatState>) =>
        setChatState((draft) => {
          Object.assign(draft, patch);
        }),
      updateSettings: vi.fn(),
      updateShell,
      view: () => "chats",
      record: () => record,
    });
    record = createRecordFeed(value.recordHooks);
    return () => {
      value.dispose();
      end();
    };
  });
  disposers.push(dispose);
  flush();
  return {
    value,
    chatState,
    setChatState,
    handlers: () => handlers,
    commands,
    setConnected,
    updateShell,
    command,
  };
}

describe("working indicator reconciliation", () => {
  it("retires every stale Chat and Group Run after a cursor-expired calibration", async () => {
    const neha = chat("c1", { bot: "b1", status: "idle", active_run: null });
    const karl = chat("c2", { bot: "b2", status: "idle", active_run: null });
    const bob = chat("c3", { bot: "b3", status: "failed", active_run: null });
    const dev = group("g1", { status: "idle", active_runs: [] });
    const command = commandOf({
      chat_list: [neha, karl, bob],
      group_list: [dev],
      attention_list: { items: [] },
      chat_read: { messages: [], has_more: false },
      bot_show: () => ({ bot: null, computer: null, chat: neha }),
      file_list: [],
      approval_list: [],
      question_list: [],
      vault_list: { entries: [], requests: [] },
    });
    const { value, chatState, handlers } = runtimeWith(command, {
      state: {
        chats: [neha, karl, bob],
        groups: [dev],
        activeGroup: dev,
        runs: {
          c1: { active: { r1: "running" }, last: null },
          c2: { active: { r2: "running" }, last: null },
          c3: { active: { r3: "running" }, last: null },
          g1: { active: { gr1: "running" }, last: null },
        },
        waits: {
          r1: { reason: "control" },
          r2: { reason: "control" },
          r3: { reason: "control" },
          gr1: { reason: "control" },
        },
      },
    });

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => {
      expect(Object.keys(chatState.runs.c1?.active ?? {})).toEqual([]);
      expect(Object.keys(chatState.runs.c2?.active ?? {})).toEqual([]);
      expect(Object.keys(chatState.runs.c3?.active ?? {})).toEqual([]);
      expect(Object.keys(chatState.runs.g1?.active ?? {})).toEqual([]);
    });

    expect(chatState.waits.r1).toBeUndefined();
    expect(chatState.waits.r2).toBeUndefined();
    expect(chatState.waits.r3).toBeUndefined();
    expect(chatState.waits.gr1).toBeUndefined();
    expect(chatState.runs.c3?.last).toBe("failed");
    expect(value.chatStates().c1).toBe("idle");
    expect(value.chatStates().c2).toBe("idle");
    expect(value.chatStates().c3).toBe("failed");
    expect(value.groupStates().g1).toBe("idle");

    await value.selectChat(neha);
    await settle(() => expect(chatState.activeChat?.id).toBe("c1"));
    expect(value.chatStatus()).toBe("idle");
    expect(value.canStop()).toBe(false);
    expect(value.shownActivities()).toEqual([]);
  });

  it("replaces a dead Run with the active Run the list names", async () => {
    const working = chat("c1", { bot: "b1", status: "working", active_run: "runB" });
    const command = commandOf({
      chat_list: [working],
      group_list: [],
      attention_list: { items: [] },
    });
    const { value, chatState, handlers } = runtimeWith(command, {
      state: {
        chats: [chat("c1", { bot: "b1" })],
        runs: { c1: { active: { runA: "running" }, last: null } },
      },
    });

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(Object.keys(chatState.runs.c1?.active ?? {})).toEqual(["runB"]));
    expect(chatState.runs.c1?.active.runB).toBe("running");
    expect(value.chatStates().c1).toBe("working");

    handlers().onEvent?.(
      event(
        "neha.run.finished",
        { run: "runB", status: "succeeded", reply: null, usage: null, error: null },
        "5",
      ),
    );
    flush();
    expect(Object.keys(chatState.runs.c1?.active ?? {})).toEqual([]);
    expect(value.chatStates().c1).toBe("idle");
  });

  it("retires a stale waiting Run and its wait when a working list names another active Run", async () => {
    const working = chat("c1", { bot: "b1", status: "working", active_run: "runB" });
    const command = commandOf({
      chat_list: [working],
      group_list: [],
      attention_list: { items: [] },
    });
    const { value, chatState, handlers } = runtimeWith(command, {
      state: {
        chats: [chat("c1", { bot: "b1" })],
        runs: { c1: { active: { runA: "waiting" }, last: null } },
        waits: {
          runA: {
            reason: "control_request",
            text: "Look",
            request: "t1",
            answer: null,
          },
        },
      },
    });

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(Object.keys(chatState.runs.c1?.active ?? {})).toEqual(["runB"]));
    expect(chatState.runs.c1?.active).toEqual({ runB: "running" });
    expect(chatState.runs.c1?.active.runA).toBeUndefined();
    expect(chatState.waits.runA).toBeUndefined();
    expect(value.chatStates().c1).toBe("working");
  });

  it("keeps a Run that started while the list read was in flight", async () => {
    let resolveChats!: (value: Chat[]) => void;
    const chatList = new Promise<Chat[]>((resolve) => {
      resolveChats = resolve;
    });
    const command = commandOf({
      chat_list: () => chatList,
      group_list: [],
      attention_list: { items: [] },
    });
    const { value, chatState, handlers } = runtimeWith(command, {
      state: {
        chats: [chat("c1", { bot: "b1" })],
        runs: { c1: { active: { rOld: "running" }, last: null } },
      },
    });

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(command).toHaveBeenCalledWith("chat_list"));
    handlers().onEvent?.(event("neha.run.started", { run: "rNew", chat: "c1", bot: "b1" }, "2"));
    flush();
    expect(chatState.runs.c1?.active.rNew).toBe("running");

    resolveChats([chat("c1", { bot: "b1", status: "idle", active_run: null })]);
    await settle(() => expect(chatState.runs.c1?.active.rOld).toBeUndefined());
    expect(chatState.runs.c1?.active.rNew).toBe("running");
    expect(value.chatStates().c1).toBe("working");
  });

  it("reconciles a stale Run when bot_show answers active_run null for a failed Chat", async () => {
    const failed = chat("c1", { bot: "b1", status: "failed", active_run: null });
    const command = commandOf({
      chat_read: { messages: [], has_more: false },
      bot_show: { bot: null, computer: null, chat: failed },
      file_list: [],
      approval_list: [],
      question_list: [],
      vault_list: { entries: [], requests: [] },
    });
    const { value, chatState } = runtimeWith(command, {
      state: {
        chats: [chat("c1", { bot: "b1" })],
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await value.selectChat(failed);
    await settle(() => expect(chatState.runs.c1?.active.r1).toBeUndefined());
    expect(chatState.runs.c1?.last).toBe("failed");
    expect(value.chatStatus()).toBe("failed");
    expect(value.canStop()).toBe(false);
  });

  it("recycles a terminal Run restored for history when it still lingers in active", async () => {
    const idle = chat("c1", { bot: "b1", status: "idle", active_run: null });
    const message = {
      id: "m1",
      chat: "c1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "go",
      file: null,
      at,
      seq: "1",
      run: "r1",
      runs: [],
      mentions: [],
      all_bots: false,
    } as unknown as Message;
    const command = commandOf({
      chat_read: { messages: [message], has_more: false },
      bot_show: { bot: null, computer: null, chat: idle },
      run_show: runView("r1", "c1", { status: "failed", error: "boom" }),
      file_list: [],
      approval_list: [],
      question_list: [],
      vault_list: { entries: [], requests: [] },
    });
    const { value, chatState } = runtimeWith(command, {
      state: {
        chats: [idle],
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await value.selectChat(idle);
    await settle(() => expect(chatState.runs.c1?.active.r1).toBeUndefined());
    expect(value.canStop()).toBe(false);
  });

  it("silently settles Stop when the Space says the Run already finished", async () => {
    const working = chat("c1", { bot: "b1", status: "working", active_run: "r1" });
    const idle = chat("c1", { bot: "b1", status: "idle", active_run: null });
    let finished = false;
    const command = commandOf({
      chat_read: { messages: [], has_more: false },
      bot_show: () => ({ bot: null, computer: null, chat: finished ? idle : working }),
      run_show: runView("r1", "c1", { status: "running" }),
      run_stop: () => {
        finished = true;
        throw new ProtocolError(
          "invalid_argument",
          "the run already finished; there is nothing to stop",
        );
      },
      chat_list: [idle],
      group_list: [],
      attention_list: { items: [] },
      file_list: [],
      approval_list: [],
      question_list: [],
      vault_list: { entries: [], requests: [] },
    });
    const { value, chatState, updateShell } = runtimeWith(command, {
      state: {
        chats: [working],
        activeChat: working,
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await value.selectChat(working);
    await settle(() => expect(value.shownActivity()?.run).toBe("r1"));
    expect(await value.stopRun()).toBe(true);
    await settle(() => expect(Object.keys(chatState.runs.c1?.active ?? {})).toEqual([]));
    expect(value.canStop()).toBe(false);
    expect(value.chatStatus()).toBe("idle");
    const errors = updateShell.mock.calls
      .map(([patch]) => (patch as { error?: unknown }).error)
      .filter((error) => error != null);
    expect(errors).toEqual([]);
  });

  it("silently settles Stop when the Space reports the Run is gone", async () => {
    const working = chat("c1", { bot: "b1", status: "working", active_run: "r1" });
    const command = commandOf({
      chat_read: { messages: [], has_more: false },
      bot_show: { bot: null, computer: null, chat: working },
      run_show: runView("r1", "c1", { status: "running" }),
      run_stop: () => {
        throw new ProtocolError("not_found", "no such Run");
      },
      chat_list: [chat("c1", { bot: "b1", status: "idle", active_run: null })],
      group_list: [],
      attention_list: { items: [] },
      file_list: [],
      approval_list: [],
      question_list: [],
      vault_list: { entries: [], requests: [] },
    });
    const { value, chatState } = runtimeWith(command, {
      state: {
        chats: [working],
        activeChat: working,
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await value.selectChat(working);
    await settle(() => expect(value.shownActivity()?.run).toBe("r1"));
    expect(await value.stopRun()).toBe(true);
    await settle(() => expect(Object.keys(chatState.runs.c1?.active ?? {})).toEqual([]));
    expect(value.canStop()).toBe(false);
  });

  it("reconciles Group active_runs and clears orphan groupActivities", async () => {
    const live = group("g1", {
      status: "working",
      active_runs: [{ run: "gr1", bot: "b2", status: "running" }],
    });
    const idle = group("g1", { status: "idle", active_runs: [] });
    const command = commandOf({
      chat_list: [],
      group_list: [idle],
      attention_list: { items: [] },
    });
    const { value, chatState, handlers } = runtimeWith(command, {
      state: {
        groups: [live],
        activeGroup: live,
        activeChat: null,
      },
    });

    value.handleRecordEvent(event("neha.run.started", { run: "gr1", chat: "g1", bot: "b2" }, "2"));
    value.handleRecordEvent(
      event("neha.action.started", { run: "gr1", step: 1, action: "a1", tool: "shell" }, "3"),
    );
    flush();
    expect(value.shownActivities()).toHaveLength(1);

    await value.startFollowing();
    handlers().onSnapshot?.([], "4", false);
    await settle(() => expect(Object.keys(chatState.runs.g1?.active ?? {})).toEqual([]));
    expect(value.shownActivities()).toEqual([]);
    expect(value.groupStates().g1).toBe("idle");
  });
});

describe("offline degradation", () => {
  it("degrades working projection after three seconds and restores or converges on reconnect", async () => {
    const working = chat("c1", { bot: "b1", status: "working", active_run: "r1" });
    const idle = chat("c1", { bot: "b1", status: "idle", active_run: null });
    let serverChat = working;
    const command = commandOf({
      chat_list: () => [serverChat],
      group_list: [],
      attention_list: { items: [] },
    });
    const { value, chatState, handlers, setConnected } = runtimeWith(command, {
      state: {
        chats: [working],
        activeChat: working,
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await value.startFollowing();
    setConnected(false);
    vi.advanceTimersByTime(2_999);
    flush();
    expect(value.connectionUncertain()).toBe(false);
    expect(value.chatStatus()).toBe("working");
    expect(value.canStop()).toBe(true);

    vi.advanceTimersByTime(1);
    flush();
    expect(value.connectionUncertain()).toBe(true);
    expect(value.chatStatus()).toBe("idle");
    expect(value.chatStates().c1).toBe("idle");
    expect(value.canStop()).toBe(false);
    expect(value.busyChat()).toBe(false);
    // The raw projection stays intact for the reconnect to reconcile.
    expect(chatState.runs.c1?.active.r1).toBe("running");

    setConnected(true);
    flush();
    expect(value.connectionUncertain()).toBe(false);
    expect(value.chatStatus()).toBe("working");
    expect(value.canStop()).toBe(true);

    serverChat = idle;
    handlers().onSnapshot?.([], "2", false);
    await settle(() => expect(Object.keys(chatState.runs.c1?.active ?? {})).toEqual([]));
    expect(value.chatStatus()).toBe("idle");
    expect(value.canStop()).toBe(false);
  });

  it("degrades immediately when the device is offline", () => {
    setOnline(false);
    const working = chat("c1", { bot: "b1", status: "working", active_run: "r1" });
    const { value } = runtimeWith(commandOf({}), {
      state: {
        chats: [working],
        activeChat: working,
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });
    flush();
    expect(value.connectionUncertain()).toBe(true);
    expect(value.chatStatus()).toBe("idle");
    expect(value.canStop()).toBe(false);
  });
});

describe("empty Work jobline verification", () => {
  it("checks once after eight seconds and recycles a finished Run", async () => {
    const stale = chat("c1", {
      bot: "b1",
      status: "working",
      active_run: "r1",
    });
    const idle = chat("c1", {
      bot: "b1",
      status: "idle",
      active_run: null,
    });
    let botShows = 0;
    const command = commandOf({
      bot_show: () => {
        botShows += 1;
        return { bot: null, computer: null, chat: idle };
      },
      chat_list: [idle],
      group_list: [],
      attention_list: { items: [] },
    });
    const { value, chatState } = runtimeWith(command, {
      state: {
        chats: [stale],
        activeChat: stale,
        conversationLoaded: true,
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await vi.advanceTimersByTimeAsync(7_999);
    flush();
    expect(botShows).toBe(0);
    await vi.advanceTimersByTimeAsync(1);
    await settle(() => expect(chatState.runs.c1?.active.r1).toBeUndefined());
    expect(botShows).toBe(1);
    expect(value.chatStatus()).toBe("idle");

    await vi.advanceTimersByTimeAsync(30_000);
    flush();
    expect(botShows).toBe(1);
  });

  it("reads a still-active Run once to fill an Activity card and never polls again", async () => {
    const live = chat("c1", {
      bot: "b1",
      status: "working",
      active_run: "r1",
    });
    let botShows = 0;
    const command = commandOf({
      bot_show: () => {
        botShows += 1;
        return { bot: null, computer: null, chat: live };
      },
      run_show: runView("r1", "c1", {
        status: "running",
        actions: [
          {
            id: "a1",
            step: 1,
            tool: "shell",
            arguments: {},
            status: "running",
            output: "",
            truncated: false,
            omitted_bytes: 0,
            error: null,
          } as unknown as RunView["actions"][number],
        ],
      }),
      chat_list: [live],
      group_list: [],
      attention_list: { items: [] },
    });
    const { value, command: commandSpy } = runtimeWith(command, {
      state: {
        chats: [live],
        activeChat: live,
        conversationLoaded: true,
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await vi.advanceTimersByTimeAsync(8_000);
    await settle(() => expect(value.shownActivities()).toHaveLength(1));
    expect(botShows).toBe(1);
    expect(commandSpy).toHaveBeenCalledWith("run_show", { run: "r1" }, 10_000);

    await vi.advanceTimersByTimeAsync(30_000);
    flush();
    expect(botShows).toBe(1);
  });

  it("drops a late verifyShellWork run_show answer when the Run settled while in flight", async () => {
    const live = chat("c1", { bot: "b1", status: "working", active_run: "r1" });
    let resolveRunShow!: (view: RunView) => void;
    const runShowPromise = new Promise<RunView>((resolve) => {
      resolveRunShow = resolve;
    });
    const command = commandOf({
      chat_list: [live],
      group_list: [],
      attention_list: { items: [] },
      bot_show: { bot: null, computer: null, chat: live },
      run_show: () => runShowPromise,
      chat_read: { messages: [], has_more: false },
      file_list: [],
      approval_list: [],
      question_list: [],
      vault_list: { entries: [], requests: [] },
    });
    const {
      value,
      chatState,
      handlers,
      command: commandSpy,
    } = runtimeWith(command, {
      state: {
        chats: [live],
        activeChat: live,
        conversationLoaded: true,
      },
    });

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.runs.c1?.active.r1).toBe("running"));

    await vi.advanceTimersByTimeAsync(8_000);
    await settle(() => expect(commandSpy).toHaveBeenCalledWith("run_show", { run: "r1" }, 10_000));

    value.handleRecordEvent(
      event(
        "neha.run.finished",
        { run: "r1", status: "failed", reply: null, usage: null, error: "boom" },
        "5",
      ),
    );
    flush();
    expect(value.chatStatus()).toBe("failed");

    resolveRunShow(
      runView("r1", "c1", {
        status: "running",
        actions: [
          {
            id: "a1",
            step: 1,
            tool: "shell",
            arguments: {},
            status: "running",
            output: "",
            truncated: false,
            omitted_bytes: 0,
            error: null,
          } as unknown as RunView["actions"][number],
        ],
      }),
    );
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(Object.keys(chatState.runs.c1?.active ?? {})).toEqual([]);
    expect(value.chatStatus()).toBe("failed");
    expect(value.shownActivities()).toEqual([]);
  });

  it("drops a late verifyShellWork run_show answer when a newer Run is already followed", async () => {
    const live = chat("c1", { bot: "b1", status: "working", active_run: "r1" });
    let resolveRunShow!: (view: RunView) => void;
    const runShowPromise = new Promise<RunView>((resolve) => {
      resolveRunShow = resolve;
    });
    const command = commandOf({
      bot_show: { bot: null, computer: null, chat: live },
      run_show: () => runShowPromise,
      chat_read: { messages: [], has_more: false },
      file_list: [],
      approval_list: [],
      question_list: [],
      vault_list: { entries: [], requests: [] },
    });
    const {
      value,
      chatState,
      command: commandSpy,
    } = runtimeWith(command, {
      state: {
        chats: [live],
        activeChat: live,
        conversationLoaded: true,
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await vi.advanceTimersByTimeAsync(8_000);
    await settle(() => expect(commandSpy).toHaveBeenCalledWith("run_show", { run: "r1" }, 10_000));

    value.handleRecordEvent(event("neha.run.started", { run: "r2", chat: "c1", bot: "b1" }, "6"));
    value.handleRecordEvent(
      event("neha.action.started", { run: "r2", step: 1, action: "a2", tool: "shell" }, "7"),
    );
    flush();
    expect(value.shownActivity()?.run).toBe("r2");

    resolveRunShow(runView("r1", "c1", { status: "succeeded" }));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(value.shownActivity()?.run).toBe("r2");
    expect(chatState.runs.c1?.active.r2).toBe("running");
    expect(commandSpy).not.toHaveBeenCalledWith("chat_read", expect.anything());
  });

  it("refreshes the active Chat when verifyShellWork finds a terminal succeeded Run", async () => {
    const live = chat("c1", { bot: "b1", status: "working", active_run: "r1" });
    const reply = {
      id: "m-reply",
      chat: "c1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Done!",
      file: null,
      at,
      seq: "9",
      run: "r1",
      runs: [],
      mentions: [],
      all_bots: false,
    } as unknown as Message;
    const command = commandOf({
      bot_show: { bot: null, computer: null, chat: live },
      run_show: runView("r1", "c1", { status: "succeeded" }),
      chat_read: { messages: [reply], has_more: false },
      file_list: [],
      approval_list: [],
      question_list: [],
      vault_list: { entries: [], requests: [] },
    });
    const {
      value,
      chatState,
      command: commandSpy,
    } = runtimeWith(command, {
      state: {
        chats: [live],
        activeChat: live,
        conversationLoaded: true,
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await vi.advanceTimersByTimeAsync(8_000);
    await settle(() => expect(chatState.messages.map((item) => item.id)).toEqual(["m-reply"]));
    expect(commandSpy).toHaveBeenCalledWith("chat_read", { chat: "c1", limit: 50 });
    expect(Object.keys(chatState.runs.c1?.active ?? {})).toEqual([]);
    expect(value.chatStatus()).toBe("idle");
  });

  it("preserves a settled failed Run when an in-flight stopRun rejects as already finished", async () => {
    const working = chat("c1", { bot: "b1", status: "working", active_run: "r1" });
    let rejectStop!: (reason: unknown) => void;
    const stopPromise = new Promise<unknown>((_, reject) => {
      rejectStop = reject;
    });
    const command = commandOf({
      chat_read: { messages: [], has_more: false },
      bot_show: { bot: null, computer: null, chat: working },
      run_show: runView("r1", "c1", { status: "running" }),
      run_stop: () => stopPromise,
      file_list: [],
      approval_list: [],
      question_list: [],
      vault_list: { entries: [], requests: [] },
    });
    const { value, chatState } = runtimeWith(command, {
      state: {
        chats: [working],
        activeChat: working,
        runs: { c1: { active: { r1: "running" }, last: null } },
      },
    });

    await value.selectChat(working);
    await settle(() => expect(value.shownActivity()?.run).toBe("r1"));

    const stopping = value.stopRun();
    await settle(() => expect(command).toHaveBeenCalledWith("run_stop", { run: "r1" }));

    value.handleRecordEvent(
      event(
        "neha.run.finished",
        { run: "r1", chat: "c1", status: "failed", reply: null, usage: null, error: "boom" },
        "5",
      ),
    );
    flush();
    expect(chatState.runs.c1?.last).toBe("failed");

    rejectStop(new ProtocolError("invalid_argument", "the run already finished"));
    expect(await stopping).toBe(true);
    expect(chatState.runs.c1?.last).toBe("failed");
    expect(value.chatStatus()).toBe("failed");
  });

  it("skips already-settled Runs when reporting retired Runs in reconcileChatRuns", () => {
    const [state, setState] = createStore<ChatState>({
      ...emptyChatState(),
      runs: {
        c1: { active: { r2: "running" }, last: "failed" },
      },
    });
    const retired = reconcileChatRuns(setState, "c1", [], new Set(["r1", "r2"]), "failed");
    flush();
    expect(retired).toEqual(["r2"]);
    expect(state.runs.c1?.active).toEqual({});
    expect(state.runs.c1?.last).toBe("failed");
  });
});
