import { createRoot, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Approval,
  Chat,
  Commands,
  Group,
  GroupApproval,
  Message,
  RecordEvent,
  RunView,
  SubscriptionHandlers,
} from "@/shared/api";
import { createChatRuntime } from "./runtime";
import { type ChatState, emptyChatState } from "./store";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const disposers: (() => void)[] = [];

afterEach(() => {
  vi.useRealTimers();
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

function runtime(
  options: {
    state?: Partial<ReturnType<typeof emptyChatState>>;
    groups?: Group[];
    boards?: string[];
    groupFails?: boolean;
    runShow?: RunView;
    messages?: Message[];
  } = {},
) {
  const command = vi.fn(async (name: string) => {
    if (name === "notification_list") return { mutes: [] };
    if (name === "presence_report") return {};
    if (name === "group_list") {
      if (options.groupFails === true) throw new Error("group_list unavailable");
      return (options.groups ?? []).map((group) => ({ ...group }));
    }
    if (name === "chat_list" || name === "approval_list") return [];
    if (name === "bot_list") return [];
    if (name === "conversation_read" || name === "chat_read") {
      return { messages: options.messages ?? [], has_more: false };
    }
    if (name === "file_list") return [];
    if (name === "bot_show") return { bot: null, computer: null };
    if (name === "question_list") return [];
    if (name === "vault_list") return { entries: [], requests: [] };
    if (name === "run_show" && options.runShow) return options.runShow;
    if (name === "run_stop") return {};
    throw new Error(`unexpected command ${name}`);
  });
  let handlers!: SubscriptionHandlers;
  const commands = {
    command,
    subscribe: vi.fn(async (value: SubscriptionHandlers) => {
      handlers = value;
    }),
    supportsAutomations: () => true,
  } as unknown as Commands;
  const readComputers = vi.fn(async () => []);
  const setBoardEvents = vi.fn();
  const setBoardContentEvents = vi.fn();
  const [chatState, setChatState] = createStore({
    ...emptyChatState(),
    ...options.state,
  });
  const updateChat = vi.fn((patch: Partial<ChatState>) => {
    setChatState((draft) => {
      for (const [key, value] of Object.entries(patch)) {
        (draft as Record<string, unknown>)[key] = value;
      }
    });
  });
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
      readComputers,
      remember: vi.fn(),
      screenOf: () => ({ chat: null }),
      setChatState,
      setLibraryEvents: vi.fn(),
      setPeopleEvents: vi.fn(),
      setProviderEvents: vi.fn(),
      setComputerEvents: vi.fn(),
      setTaskEvents: vi.fn(),
      setBoardEvents,
      setBoardContentEvents,
      isBoardConversation: (conversation) => options.boards?.includes(conversation) ?? false,
      setView: vi.fn(),
      settingsOpen: () => false,
      searchOpen: () => false,
      updateChat,
      updateSettings: vi.fn(),
      updateShell: vi.fn(),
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
  return {
    value,
    command,
    readComputers,
    chatState,
    handlers: () => handlers,
    record: () => record,
    setBoardEvents,
    setBoardContentEvents,
  };
}

function event(
  kind: RecordEvent["kind"],
  data: Record<string, unknown>,
  seq = "2",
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

describe("the runtime's resumed subscription", () => {
  it("refreshes Computer state and notification mutes after a tail resume", async () => {
    const { value, command, readComputers, handlers } = runtime();
    await value.startFollowing();
    expect(command).toHaveBeenCalledWith("notification_list");
    command.mockClear();
    readComputers.mockClear();

    handlers().onSnapshot?.([], "321", true);
    await vi.waitFor(() => {
      expect(readComputers).toHaveBeenCalledTimes(1);
      expect(command).toHaveBeenCalledWith("notification_list");
    });
    await Promise.resolve();
    expect(readComputers).toHaveBeenCalledTimes(1);
    expect(command.mock.calls.filter(([name]) => name === "notification_list")).toHaveLength(1);
  });

  it("does not repeat the resume refresh for the opening tail snapshot", async () => {
    const { value, command, readComputers, handlers } = runtime();
    await value.startFollowing();
    command.mockClear();
    readComputers.mockClear();

    handlers().onSnapshot?.([], "0", false);
    await Promise.resolve();
    expect(readComputers).not.toHaveBeenCalled();
    expect(command).not.toHaveBeenCalledWith("notification_list");
  });
});

describe("the runtime's record-driven list refreshes", () => {
  it("coalesces a burst of Group, Bot, Computer, and Vault events into one read each", async () => {
    const { record, command, readComputers } = runtime();
    command.mockClear();
    readComputers.mockClear();
    vi.useFakeTimers();

    for (let index = 0; index < 20; index += 1) {
      record().handleRecordEvent(
        event("neha.group.state_changed", { group: "g1" }, String(index + 1)),
      );
    }
    for (let index = 0; index < 20; index += 1) {
      record().handleRecordEvent(
        event("neha.bot.updated", { bot: "b1", name: `Bot ${index}` }, String(index + 100)),
      );
    }
    for (let index = 0; index < 20; index += 1) {
      record().handleRecordEvent(
        event("neha.computer.updated", { computer: "c1", name: `C${index}` }, String(index + 200)),
      );
    }
    for (let index = 0; index < 20; index += 1) {
      record().handleRecordEvent(
        event("neha.vault.updated", { entry: "e1", name: `E${index}` }, String(index + 300)),
      );
    }

    const calls = (name: string) => command.mock.calls.filter(([called]) => called === name).length;
    expect(calls("group_list")).toBe(0);
    expect(calls("bot_list")).toBe(0);
    expect(calls("chat_list")).toBe(0);
    expect(readComputers).not.toHaveBeenCalled();
    expect(calls("vault_list")).toBe(0);

    await vi.advanceTimersByTimeAsync(60);
    expect(calls("group_list")).toBe(1);
    expect(calls("bot_list")).toBe(1);
    expect(calls("chat_list")).toBe(1);
    expect(readComputers).toHaveBeenCalledTimes(1);
    expect(calls("vault_list")).toBe(1);
  });
});

describe("the runtime's live Space policy", () => {
  it("updates both policies from SpaceUpdated events without reading them again", async () => {
    const { value, command, chatState, handlers } = runtime();
    await value.startFollowing();
    command.mockClear();

    handlers().onEvent?.(
      event("neha.space.updated", {
        welcome_bot: true,
        allow_personal_providers: false,
        automations_paused: true,
      }),
    );
    await Promise.resolve();
    flush();
    expect(chatState.spacePolicy).toEqual({
      allowPersonalProviders: false,
      automationsPaused: true,
    });
    expect(chatState.standing.spacePaused).toBe(true);

    // A later pause-only update keeps the policy the Space did not change.
    handlers().onEvent?.(
      event("neha.space.updated", { welcome_bot: true, automations_paused: false }),
    );
    await Promise.resolve();
    flush();
    expect(chatState.spacePolicy).toEqual({
      allowPersonalProviders: false,
      automationsPaused: false,
    });
    expect(chatState.standing.spacePaused).toBe(false);
    expect(command.mock.calls.filter(([name]) => name === "space_settings")).toHaveLength(0);
  });
});

describe("the runtime's Group approval expiry", () => {
  it("expires the audience Card and clears the Group waiting state", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Project",
      created: "2026-01-01T00:00:00.000Z",
      members: [],
      status: "waiting",
      active_runs: [],
    };
    const card: GroupApproval = {
      approval: "a1",
      conversation: "g1",
      bot: "b1",
      tool: "shell",
      cautions: [],
      waiting_on: "u2",
      decided: null,
      can_answer: false,
    };
    const { value, command, chatState, handlers } = runtime({
      state: {
        groups: [group],
        activeGroup: group,
        groupApprovals: { g1: [card] },
      },
      groups: [{ ...group, status: "idle" }],
    });
    await value.startFollowing();
    command.mockClear();
    expect(handlers().onEvent).toBeTypeOf("function");

    handlers().onEvent?.(
      event("neha.approval.expired", {
        approval: "a1",
        conversation: "g1",
        expired: true,
        can_answer: false,
      }),
    );
    await Promise.resolve();

    expect(chatState.groupApprovals.g1?.[0]?.expired).toBe(true);
    expect(chatState.groups[0]?.status).not.toBe("waiting");
    expect(chatState.activeGroup?.status).not.toBe("waiting");
    await vi.waitFor(() => expect(command).toHaveBeenCalledWith("group_list"));
  });

  it("keeps a private Chat expiry out of Group state", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Project",
      created: "2026-01-01T00:00:00.000Z",
      members: [],
      status: "waiting",
      active_runs: [],
    };
    const approval = {
      approval: "a1",
      run: "r1",
      chat: "c1",
      decided: null,
      expired: false,
    } as Approval;
    const { value, command, chatState, handlers } = runtime({
      state: {
        groups: [group],
        activeGroup: group,
        approvals: [approval],
        pending: { a1: approval },
      },
      groups: [group],
    });
    await value.startFollowing();
    command.mockClear();
    expect(handlers().onEvent).toBeTypeOf("function");

    handlers().onEvent?.(
      event("neha.approval.expired", {
        approval: "a1",
        run: "r1",
        chat: "c1",
      }),
    );
    await Promise.resolve();

    expect(chatState.approvals[0]?.expired).toBe(true);
    expect(chatState.groups[0]?.status).toBe("waiting");
    expect(chatState.activeGroup?.status).toBe("waiting");
    expect(command).not.toHaveBeenCalledWith("group_list");
  });
});

describe("the runtime's Board event split", () => {
  it("sends a Board Message to Board content and a Board event to the lists", async () => {
    const { record, setBoardEvents, setBoardContentEvents } = runtime({ boards: ["board1"] });
    record().handleRecordEvent(event("neha.message.added", { chat: "board1", message: "m1" }));
    expect(setBoardContentEvents).toHaveBeenCalledTimes(1);
    expect(setBoardEvents).not.toHaveBeenCalled();

    record().handleRecordEvent(event("neha.board.updated", { board: "board1", name: "Launch" }));
    expect(setBoardEvents).toHaveBeenCalledTimes(1);
    expect(setBoardContentEvents).toHaveBeenCalledTimes(1);
  });

  it("keeps a Chat Message out of the Board content counter", async () => {
    const { record, setBoardEvents, setBoardContentEvents, chatState } = runtime();
    record().handleRecordEvent(
      event("neha.message.added", { chat: "h1", message: "m1", text: "hello" }),
    );
    expect(setBoardContentEvents).not.toHaveBeenCalled();
    expect(setBoardEvents).not.toHaveBeenCalled();
    flush();
    // The empty store is the resumed-snapshot case: an ordinary Chat Message
    // must still reach its preview instead of being mistaken for a Board.
    const preview = chatState.previews.h1;
    expect(preview && "text" in preview ? preview.text : null).toBe("hello");
  });
});

describe("the runtime's roster preview refresh", () => {
  const chat = {
    id: "h1",
    owner: "u1",
    bot: "b1",
    status: "idle",
    active_run: null,
    plan: null,
  } as unknown as Chat;
  const group: Group = {
    id: "g1",
    owner: "u1",
    name: "Project",
    created: "2026-01-01T00:00:00.000Z",
    members: [],
    status: "idle",
    active_runs: [],
  };

  function message(
    id: string,
    seq: string,
    text: string,
    card?: Message["card"],
    chatId = "h1",
  ): Message {
    return {
      id,
      chat: chatId,
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text,
      at: `2026-01-01T00:00:0${seq}.000Z`,
      seq,
      run: null,
      file: null,
      ...(card ? { card } : {}),
    } as Message;
  }

  it("keeps the previous Message's preview when a refresh ends on a skill_save Card", async () => {
    const fixture = runtime({
      state: { chats: [chat], activeChat: chat },
      messages: [message("m1", "1", "hello"), message("m2", "2", "", { kind: "skill_save" })],
    });
    await fixture.value.refreshConversation();
    flush();

    expect(fixture.chatState.previews.h1).toEqual({
      text: "hello",
      file: false,
      card: false,
      at: "2026-01-01T00:00:01.000Z",
    });
  });

  it("still marks an ordinary app Card's preview as an app", async () => {
    const fixture = runtime({
      state: { chats: [chat], activeChat: chat },
      messages: [message("m1", "1", "", { kind: "app" })],
    });
    await fixture.value.refreshConversation();
    flush();

    expect(fixture.chatState.previews.h1).toMatchObject({
      text: "",
      file: false,
      card: true,
    });
  });

  it("clears a stale preview when the Chat holds only skill_save Cards", async () => {
    const fixture = runtime({
      state: {
        chats: [chat],
        activeChat: chat,
        previews: { h1: { text: "Sent an app", file: false, card: true } },
      },
      messages: [message("m1", "1", "", { kind: "skill_save" })],
    });
    await fixture.value.refreshConversation();
    flush();

    expect(fixture.chatState.previews.h1).toBeNull();
  });

  it("skips a skill_save root when a Group refresh picks its preview", async () => {
    const fixture = runtime({
      state: { groups: [group], activeGroup: group },
      messages: [
        message("m1", "1", "hello", undefined, "g1"),
        message("m2", "2", "", { kind: "skill_save" }, "g1"),
      ],
    });
    await fixture.value.refreshConversation();
    flush();

    expect(fixture.chatState.previews.g1).toEqual({
      text: "hello",
      file: false,
      card: false,
      at: "2026-01-01T00:00:01.000Z",
    });
  });

  it("keeps a newer Group Thread reply preview over a skill_save root", async () => {
    const fixture = runtime({
      state: {
        groups: [group],
        activeGroup: group,
        previews: {
          g1: { text: "thread reply", file: false, at: "2026-01-01T00:00:05.000Z" },
        },
      },
      messages: [message("m1", "1", "", { kind: "skill_save" }, "g1")],
    });
    await fixture.value.refreshConversation();
    flush();

    expect(fixture.chatState.previews.g1).toMatchObject({
      text: "thread reply",
      at: "2026-01-01T00:00:05.000Z",
    });
  });
});

describe("the runtime's live Question Card", () => {
  it("keeps multi and fields from a Message Card before the request lands", () => {
    const { record, chatState } = runtime();
    const fields = [
      { id: "env", label: "Environment", kind: "choice", options: ["Staging", "Production"] },
      { id: "name", label: "Release name", kind: "text", placeholder: "e.g. Spring" },
    ];
    record().handleRecordEvent(
      event(
        "neha.message.added",
        {
          chat: "h1",
          message: "mq",
          run: "r1",
          text: "Plan the release",
          card: {
            kind: "question",
            question: "q1",
            input: { text: "Plan the release", fields },
          },
        },
        "1",
        { kind: "bot", id: "b1" },
      ),
    );
    record().handleRecordEvent(
      event(
        "neha.message.added",
        {
          chat: "h1",
          message: "mq2",
          run: "r2",
          text: "Which regions?",
          card: {
            kind: "question",
            question: "q2",
            input: { text: "Which regions?", options: ["EU", "US", "Asia"] },
          },
        },
        "2",
        { kind: "bot", id: "b1" },
      ),
    );
    flush();
    expect(chatState.questions.q1?.input).toEqual({ text: "Plan the release", fields });
    expect(chatState.questions.q2?.input).toEqual({
      text: "Which regions?",
      options: ["EU", "US", "Asia"],
    });

    record().handleRecordEvent(
      event(
        "neha.question.requested",
        {
          question: "q2",
          message: "mq2",
          run: "r2",
          chat: "h1",
          bot: "b1",
          acting: "u1",
          step: 1,
          index: 0,
          call: "call-r2",
          input: {
            text: "Which regions?",
            options: ["EU", "US", "Asia"],
            multi: true,
            detail: "Pick any.",
          },
          expires_at: null,
        },
        "3",
      ),
    );
    flush();
    expect(chatState.questions.q2?.input).toEqual({
      text: "Which regions?",
      options: ["EU", "US", "Asia"],
      multi: true,
      detail: "Pick any.",
    });
    expect(chatState.questions.q2?.call).toBe("call-r2");
  });
});

describe("the runtime's deferred Group unread", () => {
  it("marks another User's Group Message unread once calibration names the Group", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Project",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    };
    const { value, record, chatState } = runtime({ groups: [group] });
    record().handleRecordEvent(
      event("neha.message.added", { chat: "g1", message: "m1", text: "hello" }, "2", {
        kind: "user",
        id: "u2",
      }),
    );
    flush();
    expect(chatState.unread.g1).not.toBe(true);

    await value.recordHooks.calibrate();
    flush();
    expect(chatState.unread.g1).toBe(true);
  });
});

describe("the runtime's deferred Group unread lifecycle", () => {
  const group: Group = {
    id: "g1",
    owner: "u1",
    name: "Project",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
  };

  function groupMessage(record: () => ReturnType<typeof createRecordFeed>) {
    record().handleRecordEvent(
      event("neha.message.added", { chat: "g1", message: "m1", text: "hello" }, "2", {
        kind: "user",
        id: "u2",
      }),
    );
  }

  it("does not resurrect a deferred unread after the session resets", async () => {
    const { value, record, chatState } = runtime({ groups: [group] });
    groupMessage(record);
    value.resetSession();
    await value.recordHooks.calibrate();
    flush();
    expect(chatState.unread.g1).not.toBe(true);
  });

  it("does not resurrect a deferred unread after the Group is forgotten", async () => {
    const { value, record, chatState } = runtime({ groups: [group] });
    groupMessage(record);
    record().handleRecordEvent(event("neha.group.deleted", { group: "g1" }));
    await value.recordHooks.calibrate();
    flush();
    expect(chatState.unread.g1).not.toBe(true);
  });
});

describe("the runtime's bounded deferred unread", () => {
  it("does not grow past the cap while the Group read keeps failing", async () => {
    const many: Group[] = Array.from({ length: 300 }, (_, index) => ({
      id: `g${index}`,
      owner: "u1",
      name: `Group ${index}`,
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    }));
    const options = { groups: [] as Group[], groupFails: true };
    const { value, record, chatState } = runtime(options);
    for (let index = 0; index < many.length; index += 1) {
      record().handleRecordEvent(
        event(
          "neha.message.added",
          { chat: `g${index}`, message: `m${index}`, text: "hello" },
          String(index + 2),
          { kind: "user", id: "u2" },
        ),
      );
    }
    await value.recordHooks.calibrate();
    options.groups = many;
    options.groupFails = false;
    await value.recordHooks.calibrate();
    flush();
    // The oldest Conversations fell out of the bounded set; the newest remain.
    expect(chatState.unread.g0).not.toBe(true);
    expect(chatState.unread.g299).toBe(true);
  });
});

describe("the runtime's run_show restore", () => {
  it("restores live summaries, result hints, the start clock, and Subagent key nodes", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "working",
      active_run: "r1",
      plan: null,
      full_access: false,
      grants: [],
      read_grants: [],
    } as unknown as Chat;
    const runShow = {
      id: "r1",
      chat: "h1",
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
      actions: [
        {
          id: "a1",
          step: 1,
          tool: "shell",
          status: "succeeded",
          arguments: { command: "ls" },
          summary: "检查配置",
          result_hint: "exit 1",
          output: "",
          truncated: false,
          omitted_bytes: 0,
          error: null,
          image: null,
        },
        {
          id: "a2",
          step: 2,
          tool: "read_file",
          status: "succeeded",
          arguments: { path: "notes.md" },
          output: "",
          truncated: false,
          omitted_bytes: 0,
          error: null,
          image: null,
        },
        {
          id: "a3",
          step: 3,
          tool: "list_files",
          status: "succeeded",
          arguments: { path: "/tmp" },
          output: "a.txt\nb.txt\n",
          truncated: false,
          omitted_bytes: 0,
          error: null,
          image: null,
        },
      ],
      plan: [{ title: "整理结果", state: "doing" }],
    } as unknown as RunView;
    const { value, record } = runtime({ state: { chats: [chat] }, runShow });
    await value.selectChat(chat);
    await vi.waitFor(() => expect(value.shownActivity()).not.toBeNull());
    const restored = value.shownActivity();
    expect(restored?.run).toBe("r1");
    expect(Number.isFinite(Date.parse(restored?.startedAt ?? ""))).toBe(true);
    expect(restored?.actions[0]).toMatchObject({
      action: "a1",
      summary: "检查配置",
      resultHint: "exit 1",
    });
    expect(restored?.actions[1]).toMatchObject({ action: "a2", summary: "notes.md" });
    expect(restored?.actions[1]?.resultHint ?? null).toBeNull();
    expect(restored?.actions[2]).toMatchObject({
      action: "a3",
      summary: "/tmp",
      resultHint: "2 entries",
    });

    record().handleRecordEvent(
      event(
        "neha.run.queued",
        {
          chat: "h1",
          run: "child-1",
          bot: "b1",
          origin: "subagent",
          subagent: "s1",
          subagent_title: "Research",
          subagent_parent: "r1",
        },
        "5",
      ),
    );
    flush();
    expect(value.shownActivity()?.subagents).toEqual([
      {
        run: "child-1",
        title: "Research",
        status: "running",
        at: "2026-01-01T00:00:00.000Z",
        bot: "b1",
      },
    ]);

    record().handleRecordEvent(
      event(
        "neha.run.started",
        {
          chat: "h1",
          run: "child-1",
          bot: "b1",
          subagent: "s1",
          subagent_title: "Research",
        },
        "6",
      ),
    );
    flush();
    expect(value.shownActivity()?.subagents?.[0]?.status).toBe("running");

    record().handleRecordEvent(
      event("neha.run.finished", { run: "child-1", status: "cancelled", error: null }, "7"),
    );
    flush();
    expect(value.shownActivity()?.subagents?.[0]?.status).toBe("stopped");
  });
});

describe("the runtime's stopped row across sessions and Chats", () => {
  const chat = {
    id: "h1",
    owner: "u1",
    bot: "b1",
    status: "working",
    active_run: "r1",
    plan: null,
    full_access: false,
    grants: [],
    read_grants: [],
  } as unknown as Chat;
  const otherChat = {
    id: "h2",
    owner: "u1",
    bot: "b2",
    status: "idle",
    active_run: null,
    plan: null,
    full_access: false,
    grants: [],
    read_grants: [],
  } as unknown as Chat;
  const runShow = {
    id: "r1",
    chat: "h1",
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
  } as unknown as RunView;

  async function stoppedRow() {
    const fixture = runtime({
      state: {
        chats: [chat, otherChat],
        activeChat: chat,
        runs: { h1: { active: { r1: "running" }, last: null } },
      },
      runShow,
    });
    await fixture.value.selectChat(chat);
    await vi.waitFor(() => expect(fixture.value.shownActivity()?.run).toBe("r1"));
    fixture
      .record()
      .handleRecordEvent(event("neha.run.started", { run: "r1", chat: "h1", bot: "b1" }, "5"));
    flush();
    await fixture.value.stopRun();
    await vi.waitFor(() => expect(fixture.value.stoppedActivity()?.run).toBe("r1"));
    return fixture;
  }

  it("clears the stopped row when the session resets", async () => {
    const { value } = await stoppedRow();
    value.resetSession();
    flush();
    expect(value.stoppedActivity()).toBeNull();
  });

  it("clears the stopped row when another Chat opens", async () => {
    const { value } = await stoppedRow();
    await value.selectChat(otherChat);
    flush();
    expect(value.stoppedActivity()).toBeNull();
  });
});

describe("stopping a Conversation's remaining work", () => {
  const chat = {
    id: "h1",
    owner: "u1",
    bot: "b1",
    status: "failed",
    active_run: null,
    plan: null,
    background: [
      { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
      { subagent: "s2", title: "Review", status: "queued", run: "sub2", can_stop: true },
    ],
  } as unknown as Chat;

  const card = (approval: string, run: string) =>
    ({
      approval,
      run,
      bot: "b1",
      chat: "h1",
      action: `act-${approval}`,
      step: 1,
      tool: "shell",
      summary: "rm -rf",
      reason: "rule",
      rule: null,
    }) as unknown as Approval;

  it("stops a live Subagent after its main Run failed and clears its Card", async () => {
    const fixture = runtime({
      state: {
        chats: [chat],
        activeChat: chat,
        runs: { h1: { active: {}, last: "failed" } },
        pending: { a1: card("a1", "sub1"), a2: card("a2", "sub2") },
      },
    });
    await fixture.value.selectChat(chat);
    flush();
    expect(fixture.value.canStop()).toBe(true);
    await fixture.value.stopRun();
    await vi.waitFor(() =>
      expect(fixture.command).toHaveBeenCalledWith("run_stop", { run: "sub1" }),
    );
    expect(
      fixture.chatState.pending.a1,
      "the stopped Subagent's Card leaves with the stop answer",
    ).toBeUndefined();
    expect(
      fixture.chatState.pending.a2,
      "a live sibling Subagent is another branch and keeps its Card",
    ).toBeDefined();
  });

  it("clears the Cards of the Subagents a stopped main Run cascades", async () => {
    const live = { ...chat, status: "working", active_run: "main" } as unknown as Chat;
    const fixture = runtime({
      state: {
        chats: [live],
        activeChat: live,
        runs: { h1: { active: { main: "running" }, last: null } },
        pending: { a1: card("a1", "sub1"), a2: card("a2", "sub2") },
      },
      runShow: {
        id: "main",
        chat: "h1",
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
        steps: [],
        actions: [],
        plan: [],
      } as unknown as RunView,
    });
    await fixture.value.selectChat(live);
    await vi.waitFor(() => expect(fixture.value.shownActivity()?.run).toBe("main"));
    await fixture.value.stopRun();
    await vi.waitFor(() =>
      expect(fixture.command).toHaveBeenCalledWith("run_stop", { run: "main" }),
    );
    expect(fixture.chatState.pending.a1).toBeUndefined();
    expect(fixture.chatState.pending.a2).toBeUndefined();
  });

  it("keeps the active time a Run worked before its wait when it resumes", async () => {
    const live = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "working",
      active_run: "r1",
      plan: null,
    } as unknown as Chat;
    const fixture = runtime({
      state: {
        chats: [live],
        activeChat: live,
        runs: { h1: { active: {}, last: null } },
      },
    });
    await fixture.value.selectChat(live);
    flush();
    // The clock is the test's from here on: the Run starts at the event's
    // own time, and every later word lands at a known instant.
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:45.000Z"));
    fixture
      .record()
      .handleRecordEvent(event("neha.run.started", { run: "r1", chat: "h1", bot: "b1" }, "5"));
    flush();
    expect(fixture.value.shownActivity()?.startedAt).toBe("2026-01-01T00:00:00.000Z");
    fixture
      .record()
      .handleRecordEvent(
        event(
          "neha.run.waiting",
          { run: "r1", reason: "control", text: null, answer: null, request: null },
          "6",
        ),
      );
    flush();
    // The Approval Card takes the row's place while the Run waits.
    expect(fixture.value.shownActivity()).toBeNull();
    // The User reads the Card for five minutes before the Run resumes: the
    // clock restarts at the resume, the 45s the Run worked before the wait
    // stays banked, and the wait itself never counts.
    vi.setSystemTime(new Date("2026-01-01T00:05:45.000Z"));
    fixture
      .record()
      .handleRecordEvent(
        event("neha.run.resumed", { run: "r1", reason: "control", instruction: "continue" }, "7"),
      );
    flush();
    expect(fixture.value.shownActivity()).toMatchObject({
      run: "r1",
      startedAt: "2026-01-01T00:05:45.000Z",
      activeMs: 45_000,
    });
  });
});

describe("the runtime's restored failure class", () => {
  function failedView(overrides: Record<string, unknown> = {}): RunView {
    return {
      id: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      command: "c1",
      origin: "user",
      quiet: false,
      message: "m1",
      delivered: true,
      seq: "1",
      status: "failed",
      reply: null,
      usage: null,
      usage_seq: "1",
      error: "I could not answer: the Provider rejected the credential (HTTP 401): invalid API key",
      error_code: "auth_failed",
      approval: null,
      vault_request: null,
      question: null,
      cwd: null,
      once_grant: null,
      steps: [{ index: 1, tool_calls: 0 }],
      actions: [],
      plan: [],
      ...overrides,
    } as unknown as RunView;
  }

  it("restores a failed Run's error code when a Chat opens on it", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "failed",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const reply = {
      id: "m2",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "The Provider rejected the credential.",
      at: "2026-01-01T00:00:01.000Z",
      seq: "2",
      run: "r1",
      file: null,
    } as Message;
    const fixture = runtime({
      state: { chats: [chat], activeChat: chat },
      runShow: failedView(),
      messages: [reply],
    });
    await fixture.value.selectChat(chat);
    await vi.waitFor(() => expect(fixture.value.shownActivity()?.run).toBe("r1"));
    expect(fixture.value.shownActivity()).toMatchObject({
      failed: true,
      errorCode: "auth_failed",
    });
  });

  it("keeps the error code when a failed RunView lands for the followed Run", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "failed",
      active_run: "r1",
      plan: null,
    } as unknown as Chat;
    const fixture = runtime({
      state: {
        chats: [chat],
        activeChat: chat,
        runs: { h1: { active: { r1: "running" }, last: null } },
      },
      runShow: failedView({
        error: "I could not answer: the Provider cut the reply at its output limit",
        error_code: "truncated",
      }),
    });
    await fixture.value.selectChat(chat);
    await vi.waitFor(() => expect(fixture.value.shownActivity()?.run).toBe("r1"));
    expect(fixture.value.shownActivity()).toMatchObject({
      failed: true,
      errorCode: "truncated",
    });
  });
});

describe("the runtime's resumed waits", () => {
  async function waitingFixture(extraState: Partial<ReturnType<typeof emptyChatState>> = {}) {
    const live = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "working",
      active_run: "r1",
      plan: null,
    } as unknown as Chat;
    const fixture = runtime({
      state: {
        chats: [live],
        activeChat: live,
        runs: { h1: { active: { r1: "running" }, last: null } },
        ...extraState,
      },
    });
    await fixture.value.selectChat(live);
    fixture
      .record()
      .handleRecordEvent(event("neha.run.started", { run: "r1", chat: "h1", bot: "b1" }, "5"));
    flush();
    expect(fixture.value.shownActivity()?.startedAt).toBe("2026-01-01T00:00:00.000Z");
    fixture
      .record()
      .handleRecordEvent(
        event(
          "neha.run.waiting",
          { run: "r1", reason: "control", text: null, answer: null, request: null },
          "6",
        ),
      );
    flush();
    expect(fixture.value.shownActivity()).toBeNull();
    return fixture;
  }

  it("resumes a followed Run when its Approval expires", async () => {
    const fixture = await waitingFixture();
    fixture
      .record()
      .handleRecordEvent(event("neha.approval.expired", { approval: "a1", run: "r1" }, "7"));
    flush();
    const resumed = fixture.value.shownActivity();
    expect(resumed?.run).toBe("r1");
    expect(Date.parse(resumed?.startedAt ?? "")).toBeGreaterThan(
      Date.parse("2026-01-01T00:00:00.000Z"),
    );
  });

  it("resumes a followed Run when its Credential request expires", async () => {
    const fixture = await waitingFixture();
    fixture
      .record()
      .handleRecordEvent(event("neha.credential.expired", { request: "v1", run: "r1" }, "7"));
    flush();
    expect(fixture.value.shownActivity()?.run).toBe("r1");
  });

  it("resumes a followed Run when another Group member decides its Approval without run on the wire", async () => {
    // The acting user holds the full Approval card locally (with `run: "r1"`).
    // When another Group member decides it, the server's audience projection
    // strips `run` and sends `{ approval, conversation, decided }`.
    const fixture = await waitingFixture({
      pending: {
        a1: {
          approval: "a1",
          run: "r1",
          chat: "g1",
          bot: "b1",
          acting: "u1",
          action: "act-1",
          step: 1,
          index: 0,
          call: "c1",
          tool: "shell",
          summary: "ls",
          arguments: {},
          reason: "rule",
          decided: null,
          expired: false,
          expires_at: null,
          seq: "6",
        },
      },
    });
    fixture
      .record()
      .handleRecordEvent(
        event("neha.approval.decided", { approval: "a1", conversation: "g1", decided: true }, "7"),
      );
    flush();
    const resumed = fixture.value.shownActivity();
    expect(resumed?.run).toBe("r1");
    expect(Date.parse(resumed?.startedAt ?? "")).toBeGreaterThan(
      Date.parse("2026-01-01T00:00:00.000Z"),
    );
    expect(fixture.chatState.pending.a1).toBeUndefined();
    expect(fixture.chatState.approvalDecisions.a1?.decided).toBe(true);
  });

  it("resumes a followed Run when a Group Approval expires without run on the wire", async () => {
    const fixture = await waitingFixture({
      groupApprovals: {
        g1: [
          {
            approval: "a2",
            run: "r1",
            chat: "g1",
            bot: "b1",
            acting: "u1",
            action: "act-2",
            step: 1,
            index: 0,
            call: "c2",
            tool: "shell",
            summary: "ls",
            arguments: {},
            reason: "rule",
            decided: null,
            expired: false,
            expires_at: null,
            seq: "6",
          },
        ],
      },
    });
    fixture
      .record()
      .handleRecordEvent(
        event("neha.approval.expired", { approval: "a2", conversation: "g1" }, "7"),
      );
    flush();
    const resumed = fixture.value.shownActivity();
    expect(resumed?.run).toBe("r1");
    expect(Date.parse(resumed?.startedAt ?? "")).toBeGreaterThan(
      Date.parse("2026-01-01T00:00:00.000Z"),
    );
  });

  it("retires a yielded queued Hosted Computer Run quietly without flashing Stopped on send", async () => {
    const bot = { id: "b1", owner: "u1", name: "Beta", computer: "c1", chat: "ch1" } as never;
    const hosted = {
      id: "c1",
      name: "Default Computer",
      kind: "hosted",
      owner: "u1",
      online: false,
      queued: true,
    } as never;
    const activeChat: Chat = {
      id: "ch1",
      owner: "u1",
      bot: "b1",
      status: "working",
      active_run: "r1",
      plan: null,
    };
    const fixture = runtime({
      state: {
        activeChat,
        activeBot: bot,
        bots: [bot],
        computers: [hosted],
        runs: { ch1: { active: { r1: "running" }, last: null } },
      },
    });
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "message_send") {
        // Simulate the Space committing R1's cancelled yield in the same batch
        // before the send receipt resolves on the client.
        fixture
          .record()
          .handleRecordEvent(
            event(
              "neha.run.finished",
              { run: "r1", status: "cancelled", error: null, reply: null },
              "10",
            ),
          );
        return {
          message: "m2",
          targets: [{ kind: "queued", bot: "b1", run: "r2", position: 1 }],
        };
      }
      if (name === "chat_read" || name === "conversation_read") {
        return { messages: [], has_more: false };
      }
      if (name === "file_list" || name === "question_list") return [];
      if (name === "vault_list") return { entries: [], requests: [] };
      if (name === "bot_show") return { bot, computer: hosted };
      return {};
    });

    await fixture.value.sendMessage("hello without computer", []);
    flush();
    expect(fixture.value.stoppedActivity()).toBeNull();
  });

  it("clears thread registry entries when a Group is forgotten", () => {
    const group = {
      id: "g1",
      owner: "u1",
      name: "Ops",
      created: "2026-01-01T00:00:00.000Z",
      members: [],
      status: "idle",
      active_runs: [],
    } as never;
    const fixture = runtime({
      state: { groups: [group] },
    });
    fixture.value.noteThreads([
      {
        id: "m-reply",
        chat: "g1",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        text: "Done",
        at: "2026-01-01T00:00:01.000Z",
        seq: "2",
        run: "r-thread",
        thread_id: "m-root",
        file: null,
      } as Message,
    ]);
    expect(fixture.value.runThreadOf("r-thread")).toBe("m-root");

    fixture.record().handleRecordEvent(event("neha.group.deleted", { group: "g1" }, "3"));
    flush();
    expect(fixture.value.runThreadOf("r-thread")).toBeUndefined();
  });
});
