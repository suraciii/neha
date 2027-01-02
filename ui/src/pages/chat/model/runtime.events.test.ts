import { createRoot, createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Approval,
  Bot,
  Chat,
  Commands,
  FileSummary,
  Group,
  GroupApproval,
  Message,
  RecordEvent,
  RunView,
  SubscriptionHandlers,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { type ChatView, createChatRuntime } from "./runtime";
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
    files?: FileSummary[];
    boardCheckThrows?: boolean;
    view?: () => ChatView;
    settingsOpen?: () => boolean;
    searchOpen?: () => boolean;
    setView?: (view: ChatView) => void;
    isMobile?: () => boolean;
    overlayOpen?: () => boolean;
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
    if (name === "file_list") return options.files ?? [];
    if (name === "bot_show") return { bot: null, computer: null };
    if (name === "question_list") return [];
    if (name === "vault_list") return { entries: [], requests: [] };
    if (name === "run_show" && options.runShow) return options.runShow;
    if (name === "run_stop") return {};
    if (name === "subagent_stop") {
      return { subagent: "s1", status: "cancelled", runs: ["sub1"] };
    }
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
      isMobile: options.isMobile ?? (() => false),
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
      isBoardConversation: (conversation) => {
        if (options.boardCheckThrows === true) throw new Error("board check failed");
        return options.boards?.includes(conversation) ?? false;
      },
      setView: options.setView ?? vi.fn(),
      settingsOpen: options.settingsOpen ?? (() => false),
      searchOpen: options.searchOpen ?? (() => false),
      overlayOpen: options.overlayOpen,
      updateChat,
      updateSettings: vi.fn(),
      updateShell: vi.fn(),
      view: options.view ?? (() => "chats"),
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
    commands,
    readComputers,
    chatState,
    setChatState,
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

async function settleMicrotasks(): Promise<void> {
  for (let step = 0; step < 20; step += 1) await Promise.resolve();
  flush();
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

  it("marks cached Thread snapshots gapped on a non-resumed snapshot", async () => {
    const { value, handlers, record } = runtime();
    await value.startFollowing();
    value.threadCache.saveThread("g1", "t1", {
      messages: [
        {
          id: "t1",
          chat: "g1",
          author: { kind: "user", id: "u1" },
          acting: "u1",
          text: "Thread root",
          at: "2026-01-01T00:00:00.000Z",
          seq: "1",
          run: null,
          file: null,
        },
      ],
      hasEarlierMessages: false,
      olderCursor: null,
    });

    handlers().onSnapshot?.([], "snap", false);
    await Promise.resolve();
    record().handleRecordEvent(
      event(
        "neha.message.added",
        {
          chat: "g1",
          message: "r1",
          text: "Thread reply after gap",
          reply_to: "t1",
          run: null,
          runs: [],
          mentions: [],
          all_bots: false,
        },
        "5",
      ),
    );
    const cached = value.threadCache.getThread("g1", "t1");
    expect(cached?.gapped).toBe(true);
    expect(cached?.dirty).toBe(true);
    expect(cached?.messages.map((entry) => entry.id)).toEqual(["t1"]);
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

  it("narrows a Message event refresh to Messages and its Files", async () => {
    vi.useFakeTimers();
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "working",
      active_run: "r1",
      plan: null,
    } as unknown as Chat;
    const { record, command } = runtime({
      state: { chats: [chat], activeChat: chat },
    });
    command.mockClear();
    const calls = () => command.mock.calls.map(([name]) => name);

    record().handleRecordEvent(
      event("neha.message.added", { chat: "h1", message: "m1", text: "hello" }),
    );
    await vi.advanceTimersByTimeAsync(50);
    expect(calls()).toEqual(["chat_read"]);

    command.mockClear();
    record().handleRecordEvent(
      event("neha.message.added", { chat: "h1", message: "m2", text: "", file: "f1" }),
    );
    await vi.advanceTimersByTimeAsync(50);
    expect(calls()).toEqual(["chat_read", "file_list"]);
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

describe("the runtime's work progress lifecycle", () => {
  it("clears work progress when the session resets", () => {
    const { value, record } = runtime();
    record().handleRecordEvent(
      event(
        "neha.work_plan.updated",
        {
          chat: "h1",
          entries: [
            { title: "Read", state: "done" },
            { title: "Write", state: "doing" },
          ],
        },
        "3",
      ),
    );
    flush();
    expect(value.workPlans.summaryOf("h1", null)?.total).toBe(2);
    expect(value.workPlans.updatesOf("h1", null)).toHaveLength(1);

    value.resetSession();
    flush();
    expect(value.workPlans.hasSurface("h1", null)).toBe(false);
    expect(value.workPlans.summaryOf("h1", null)).toBeNull();
    expect(value.workPlans.updatesOf("h1", null)).toEqual([]);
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
      window_previews: [
        {
          id: "w1",
          app_name: "Notes",
          window_title: "Inbox",
          state: "observing",
          updated_at: "2026-01-01T00:00:02.000Z",
        },
      ],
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
    expect(restored?.windowPreviews).toEqual([
      {
        id: "w1",
        app_name: "Notes",
        window_title: "Inbox",
        state: "observing",
        updated_at: "2026-01-01T00:00:02.000Z",
      },
    ]);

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

  it("marks a restored Subagent Run even when the view's origin says user", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "waiting",
      active_run: "r1",
      plan: null,
    } as unknown as Chat;
    const runShow = {
      id: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      command: "c1",
      origin: "user",
      subagent: "s1",
      quiet: false,
      message: "m1",
      delivered: false,
      seq: "1",
      status: "waiting",
      reply: null,
      usage: null,
      usage_seq: "0",
      error: null,
      approval: null,
      vault_request: null,
      question: null,
      cwd: null,
      once_grant: null,
      steps: [],
      actions: [],
      plan: [],
      waiting: null,
    } as unknown as RunView;
    const { value } = runtime({ state: { chats: [chat] }, runShow });
    await value.selectChat(chat);
    await vi.waitFor(() => expect(value.isSubagentRun("r1")).toBe(true));
    expect(value.runOriginOf?.("r1")).toBe("user");
  });

  it("preserves an external-tainted approval context when run_show restores the origin", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "waiting",
      active_run: "r1",
      plan: null,
    } as unknown as Chat;
    const runShow = {
      id: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      command: "c1",
      origin: "automation",
      quiet: false,
      message: "m1",
      delivered: false,
      seq: "1",
      status: "waiting",
      reply: null,
      usage: null,
      usage_seq: "0",
      error: null,
      approval: "a1",
      vault_request: null,
      question: null,
      cwd: null,
      once_grant: null,
      steps: [],
      actions: [],
      plan: [],
      waiting: null,
    } as unknown as RunView;
    const { value, record, chatState } = runtime({ state: { chats: [chat] }, runShow });
    record().handleRecordEvent(
      event(
        "neha.run.queued",
        {
          chat: "h1",
          run: "r1",
          bot: "b1",
          message: "m1",
          origin: "automation",
          external_taint: true,
        },
        "1",
      ),
    );
    await value.selectChat(chat);
    await vi.waitFor(() => expect(value.runOriginOf?.("r1")).toBe("automation"));
    record().handleRecordEvent(
      event(
        "neha.approval.requested",
        {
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
          tool: "shell",
          arguments: { command: "ls" },
          summary: "ls",
          reason: "review",
          ambiguous: false,
          rule: null,
          lasting_scope: null,
          lasting_scope_display: null,
          cwd: null,
          path_style: "posix",
          cautions: [],
          handoff: false,
          expires_at: null,
        },
        "2",
      ),
    );
    flush();
    expect(chatState.approvals.find((approval) => approval.approval === "a1")?.review_context).toBe(
      "automation_external",
    );
  });

  it("reads the origin of a restored foreground Question beside an older background wait", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "waiting",
      active_run: "r-old",
      plan: null,
    } as unknown as Chat;
    const question = (id: string, run: string, seq: string) => ({
      question: id,
      answer: null,
      message: `m-${id}`,
      run,
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: `Pick ${id}` },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq,
    });
    const runView = (id: string, origin: string) =>
      ({
        id,
        chat: "h1",
        bot: "b1",
        acting: "u1",
        command: `c-${id}`,
        origin,
        quiet: false,
        message: `m-${id}`,
        delivered: false,
        seq: "1",
        status: "waiting",
        reply: null,
        usage: null,
        usage_seq: "0",
        error: null,
        approval: null,
        vault_request: null,
        question: `q-${id}`,
        cwd: null,
        once_grant: null,
        steps: [],
        actions: [],
        plan: [],
        waiting: null,
      }) as unknown as RunView;
    const fixture = runtime({ state: { chats: [chat] } });
    const fallback = fixture.command.getMockImplementation();
    const shownRuns: string[] = [];
    fixture.command.mockImplementation(async (name: string, args?: unknown) => {
      if (name === "question_list") {
        return [question("q-old", "r-old", "1"), question("q-new", "r-new", "2")] as never;
      }
      if (name === "run_show") {
        const run = String((args as { run?: string } | undefined)?.run ?? "");
        shownRuns.push(run);
        if (run === "r-old") return runView("r-old", "automation");
        if (run === "r-new") return runView("r-new", "user");
        throw new Error(`unexpected run ${run}`);
      }
      if (fallback) return fallback(name);
      throw new Error(`unexpected command ${name}`);
    });
    await fixture.value.selectChat(chat);
    await vi.waitFor(() => expect(fixture.value.runOriginOf?.("r-new")).toBe("user"));
    expect(fixture.value.runOriginOf?.("r-old")).toBe("automation");
    expect(shownRuns).toContain("r-new");
  });

  it("a run_show snapshot requested after the live frame replaces previews", async () => {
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
      actions: [],
      plan: [],
      window_previews: [
        {
          id: "w1",
          app_name: "Notes",
          window_title: "Old",
          state: "observing",
          updated_at: "2026-01-01T00:00:01.000Z",
        },
      ],
    } as unknown as RunView;
    const { value, commands } = runtime({ state: { chats: [chat] }, runShow });
    await value.selectChat(chat);
    await vi.waitFor(() => expect(value.shownActivity()?.windowPreviews).toHaveLength(1));

    commands.onWindowPreviewsChanged?.("r1", [
      {
        id: "w1",
        app_name: "Notes",
        window_title: "Live",
        state: "acted",
        updated_at: "2026-01-01T00:00:05.000Z",
      },
    ]);
    flush();
    expect(value.shownActivity()?.windowPreviews?.[0]?.window_title).toBe("Live");

    // The snapshot request starts after the live frame, so the Space's list is
    // authoritative: an evicted window must not linger on the card.
    await value.refreshConversation();
    expect(value.shownActivity()?.windowPreviews?.[0]).toMatchObject({
      id: "w1",
      window_title: "Old",
      updated_at: "2026-01-01T00:00:01.000Z",
    });
  });

  it("starts a restored running Run from its recorded started_at", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:15:00.000Z"));
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "working",
      active_run: "r1",
      plan: null,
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
      started_at: "2026-01-01T00:00:00.000Z",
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
      plan: [{ title: "Work", state: "doing" }],
    } as unknown as RunView;
    const fixture = runtime({ state: { chats: [chat] }, runShow });
    await fixture.value.selectChat(chat);
    await settleMicrotasks();
    expect(fixture.value.shownActivity()).toMatchObject({
      run: "r1",
      startedAt: "2026-01-01T00:00:00.000Z",
    });
  });

  it("counts from the page load when a restored running Run carries no started_at", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:15:00.000Z"));
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "working",
      active_run: "r1",
      plan: null,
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
      plan: [{ title: "Work", state: "doing" }],
    } as unknown as RunView;
    const fixture = runtime({ state: { chats: [chat] }, runShow });
    await fixture.value.selectChat(chat);
    await settleMicrotasks();
    expect(fixture.value.shownActivity()).toMatchObject({
      run: "r1",
      startedAt: "2026-01-01T00:15:00.000Z",
    });
  });

  it("keeps the local start clock over an earlier recorded started_at", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:15:00.000Z"));
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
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
      started_at: "2026-01-01T00:00:00.000Z",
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
      plan: [{ title: "Work", state: "doing" }],
    } as unknown as RunView;
    const fixture = runtime({ state: { chats: [chat] }, runShow });
    await fixture.value.selectChat(chat);
    flush();
    fixture.record().handleRecordEvent({
      ...event("neha.run.started", { run: "r1", chat: "h1", bot: "b1" }, "5"),
      at: "2026-01-01T00:10:00.000Z",
    });
    flush();
    expect(fixture.value.shownActivity()?.startedAt).toBe("2026-01-01T00:10:00.000Z");
    await fixture.value.refreshConversation();
    await settleMicrotasks();
    expect(fixture.value.shownActivity()).toMatchObject({
      run: "r1",
      startedAt: "2026-01-01T00:10:00.000Z",
    });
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

describe("the runtime's stopped Thread row for Group Runs", () => {
  const group: Group = {
    id: "g1",
    owner: "u1",
    name: "Team",
    created: "2026-01-01T00:00:00.000Z",
    members: [],
    status: "idle",
    active_runs: [],
  };
  function groupRuntime() {
    return runtime({
      state: { groups: [group], activeGroup: group },
      groups: [group],
    });
  }
  function started(run: string, thread: string, seq: string, bot = "b1") {
    return event(
      "neha.run.started",
      { run, chat: "g1", thread_id: thread, bot, origin: "user" },
      seq,
    );
  }
  function finished(run: string, status: string, seq: string, stopCause?: string) {
    return event(
      "neha.run.finished",
      {
        run,
        status,
        error: null,
        ...(stopCause === undefined ? {} : { stop_cause: stopCause }),
      },
      seq,
    );
  }
  function startedRoot(run: string, root: string, seq: string, bot = "b1") {
    return event(
      "neha.run.started",
      { run, chat: "g1", message: root, thread_id: root, bot, origin: "user" },
      seq,
    );
  }

  it("keeps a User-stopped Group Run as its Thread's quiet row", () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent(started("r-stop", "t1", "2"));
    record().handleRecordEvent(finished("r-stop", "cancelled", "3", "user_stop"));
    flush();
    expect(value.threadStopped("g1", "t1")?.run).toBe("r-stop");
    expect(value.threadStopped("g1", "t2")).toBeNull();
  });

  it("keeps a cancelled Run that no User stopped out of the Thread's row", () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent(started("r-yield", "t1", "2"));
    record().handleRecordEvent(finished("r-yield", "cancelled", "3"));
    flush();
    expect(value.threadStopped("g1", "t1")).toBeNull();
  });

  it("keeps the row through a new Run and retires it when the same Bot completes", () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent(started("r-stop", "t1", "2"));
    record().handleRecordEvent(finished("r-stop", "cancelled", "3", "user_stop"));
    record().handleRecordEvent(started("r-next", "t1", "4"));
    flush();
    expect(value.threadStopped("g1", "t1")?.run).toBe("r-stop");
    record().handleRecordEvent(finished("r-next", "succeeded", "5"));
    flush();
    expect(value.threadStopped("g1", "t1")).toBeNull();
  });

  it("keeps the row when a sibling Bot's Run completes in the same Thread", () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent(started("r-stop", "t1", "2", "b1"));
    record().handleRecordEvent(finished("r-stop", "cancelled", "3", "user_stop"));
    record().handleRecordEvent(started("r-other", "t1", "4", "b2"));
    record().handleRecordEvent(finished("r-other", "succeeded", "5"));
    flush();
    expect(value.threadStopped("g1", "t1")?.run).toBe("r-stop");
    expect(value.threadStopped("g1", "t1")?.bot).toBe("b1");
  });

  it("records a User-stopped Run the page did not follow", () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent(started("r-first", "t1", "2", "b1"));
    record().handleRecordEvent(started("r-second", "t1", "3", "b2"));
    record().handleRecordEvent(finished("r-second", "cancelled", "4", "user_stop"));
    flush();
    expect(value.threadStopped("g1", "t1")?.run).toBe("r-second");
  });

  it("records the row from the Stop action before its RunFinished event lands", async () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent(started("r-stop", "t1", "2"));
    flush();
    await value.stopRun();
    flush();
    expect(value.threadStopped("g1", "t1")?.run).toBe("r-stop");
  });

  it("stamps the stopped Thread row with its Acting User from the Run events", () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent({ ...started("r-stop", "t1", "2"), acting: "u1" });
    record().handleRecordEvent(finished("r-stop", "cancelled", "3", "user_stop"));
    flush();
    expect(value.threadStopped("g1", "t1")?.acting).toBe("u1");
  });

  it("records a User-stopped Group root Run as the main chat's stopped row", () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent(startedRoot("r-root", "t1", "2"));
    record().handleRecordEvent(finished("r-root", "cancelled", "3", "user_stop"));
    flush();
    expect(value.stoppedActivity()?.run).toBe("r-root");
    expect(value.threadStopped("g1", "t1")?.run).toBe("r-root");
  });

  it("keeps a User-stopped Group Thread Run out of the main chat's stopped row", () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent(started("r-thread", "t1", "2"));
    record().handleRecordEvent(finished("r-thread", "cancelled", "3", "user_stop"));
    flush();
    expect(value.threadStopped("g1", "t1")?.run).toBe("r-thread");
    expect(value.stoppedActivity()).toBeNull();
  });

  it("retires the root stopped row only when a newer root Run completes", () => {
    const { value, record } = groupRuntime();
    record().handleRecordEvent(startedRoot("r-root", "t1", "2"));
    record().handleRecordEvent(finished("r-root", "cancelled", "3", "user_stop"));
    flush();
    expect(value.stoppedActivity()?.run).toBe("r-root");

    record().handleRecordEvent(started("r-thread", "t1", "4"));
    record().handleRecordEvent(finished("r-thread", "succeeded", "5"));
    flush();
    expect(value.stoppedActivity()?.run).toBe("r-root");

    record().handleRecordEvent(startedRoot("r-next", "t2", "6"));
    record().handleRecordEvent(finished("r-next", "succeeded", "7"));
    flush();
    expect(value.stoppedActivity()).toBeNull();
  });
});

describe("taking over a 1:1 Chat's remaining main Run", () => {
  const liveChat = {
    id: "h1",
    owner: "u1",
    bot: "b1",
    status: "working",
    active_run: "r1",
    plan: null,
  } as unknown as Chat;
  const liveBot = {
    id: "b1",
    owner: "u1",
    name: "Scout",
    computer: "c1",
    chat: "h1",
  } as never;

  function liveRun(run: string, status: "running" | "queued", position?: number): RunView {
    return {
      id: run,
      chat: "h1",
      bot: "b1",
      acting: "u1",
      command: `c-${run}`,
      origin: "user",
      quiet: false,
      message: `m-${run}`,
      delivered: true,
      seq: run === "r1" ? "1" : "2",
      status,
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
      ...(position === undefined ? {} : { position }),
    } as unknown as RunView;
  }

  function fixtureWithQueue() {
    const fixture = runtime({
      state: {
        chats: [liveChat],
        activeChat: liveChat,
        activeBot: liveBot,
        bots: [liveBot],
        runs: { h1: { active: { r1: "running" }, last: null } },
      },
    });
    const fallback = fixture.command.getMockImplementation();
    let sent = 0;
    fixture.command.mockImplementation(async (name: string, args?: unknown) => {
      if (name === "run_show") {
        const run = String((args as { run?: string } | undefined)?.run ?? "");
        return liveRun(run, run === "r1" ? "running" : "queued", run === "r1" ? undefined : 2);
      }
      if (name === "message_send") {
        sent += 1;
        const run = sent === 1 ? "r2" : "r3";
        return {
          message: `m-${run}`,
          targets: [{ kind: "queued", bot: "b1", run, position: sent + 1 }],
        } as never;
      }
      if (fallback) return fallback(name);
      throw new Error(`unexpected command ${name}`);
    });
    return fixture;
  }

  it("takes over the remaining running Run and keeps its live activity without a stopped row", async () => {
    const fixture = fixtureWithQueue();
    await fixture.value.selectChat(liveChat);
    await vi.waitFor(() => expect(fixture.value.shownActivity()?.run).toBe("r1"));
    await fixture.value.sendMessage("second", []);
    await vi.waitFor(() => expect(fixture.value.queuedCancelTarget()).toBe("r2"));
    fixture
      .record()
      .handleRecordEvent(
        event("neha.action.started", { run: "r1", step: 1, action: "a1", tool: "shell" }, "6"),
      );
    flush();
    expect(fixture.value.shownActivity()?.run).toBe("r1");
    expect(fixture.value.shownActivity()?.actions.map((action) => action.action)).toContain("a1");

    fixture
      .record()
      .handleRecordEvent(
        event(
          "neha.run.finished",
          { run: "r2", chat: "h1", status: "cancelled", reply: null, usage: null, error: null },
          "7",
        ),
      );
    flush();
    expect(fixture.value.stoppedActivity()).toBeNull();
    expect(fixture.value.queuedCancelTarget()).toBeNull();
    expect(fixture.value.shownActivity()?.run).toBe("r1");
    expect(fixture.value.shownActivity()?.actions.map((action) => action.action)).toContain("a1");
    expect(fixture.value.canStop()).toBe(true);
    expect(fixture.chatState.runs.h1?.active).toEqual({ r1: "running" });
  });

  it("prefers the newest remaining queued Run and keeps its working predecessor as the stop target", async () => {
    const fixture = fixtureWithQueue();
    await fixture.value.selectChat(liveChat);
    await vi.waitFor(() => expect(fixture.value.shownActivity()?.run).toBe("r1"));
    await fixture.value.sendMessage("second", []);
    await vi.waitFor(() => expect(fixture.value.queuedCancelTarget()).toBe("r2"));
    await fixture.value.sendMessage("third", []);
    await vi.waitFor(() => expect(fixture.value.queuedCancelTarget()).toBe("r3"));

    fixture.command.mockClear();
    fixture
      .record()
      .handleRecordEvent(
        event(
          "neha.run.finished",
          { run: "r3", chat: "h1", status: "cancelled", reply: null, usage: null, error: null },
          "8",
        ),
      );
    flush();
    expect(fixture.value.stoppedActivity()).toBeNull();
    expect(fixture.value.queuedCancelTarget()).toBe("r2");
    await vi.waitFor(() =>
      expect(fixture.command).toHaveBeenCalledWith("run_show", { run: "r2" }, 10_000),
    );
    expect(fixture.value.shownActivity()?.run).toBe("r1");
    expect(fixture.value.canStop()).toBe(true);
    expect(fixture.chatState.runs.h1?.active).toEqual({ r1: "running", r2: "queued" });
  });

  it("keeps the running predecessor's work record when a Stop also cancels its queued successor", async () => {
    const fixture = fixtureWithQueue();
    await fixture.value.selectChat(liveChat);
    await vi.waitFor(() => expect(fixture.value.shownActivity()?.run).toBe("r1"));
    fixture
      .record()
      .handleRecordEvent(
        event("neha.action.started", { run: "r1", step: 1, action: "a1", tool: "shell" }, "6"),
      );
    flush();
    await fixture.value.sendMessage("second", []);
    await vi.waitFor(() => expect(fixture.value.queuedCancelTarget()).toBe("r2"));

    await fixture.value.stopRun();
    await vi.waitFor(() => expect(fixture.command).toHaveBeenCalledWith("run_stop", { run: "r1" }));
    // The Stop ends the running Run and its queued successor in one batch; the
    // queued Run's empty end must not replace the running Run's work record.
    for (const [run, seq] of [
      ["r1", "7"],
      ["r2", "8"],
    ] as const) {
      fixture.record().handleRecordEvent(
        event(
          "neha.run.finished",
          {
            run,
            chat: "h1",
            status: "cancelled",
            stop_cause: "user_stop",
            reply: null,
            usage: null,
            error: null,
          },
          seq,
        ),
      );
    }
    flush();
    expect(fixture.value.stoppedActivity()?.run).toBe("r1");
    expect(fixture.value.stoppedActivity()?.actions.map((action) => action.action)).toContain("a1");
  });

  it("does not show a ghost stopped row when a queued Run is cancelled while its predecessor works", async () => {
    const fixture = runtime({
      state: {
        chats: [liveChat],
        activeChat: liveChat,
        activeBot: liveBot,
        bots: [liveBot],
        runs: { h1: { active: { r1: "running" }, last: null } },
      },
      runShow: liveRun("r1", "running"),
    });
    await fixture.value.selectChat(liveChat);
    await vi.waitFor(() => expect(fixture.value.shownActivity()?.run).toBe("r1"));
    fixture
      .record()
      .handleRecordEvent(
        event("neha.action.started", { run: "r1", step: 1, action: "a1", tool: "shell" }, "6"),
      );
    fixture
      .record()
      .handleRecordEvent(
        event("neha.run.queued", { run: "r2", chat: "h1", bot: "b1", origin: "user" }, "7"),
      );
    fixture
      .record()
      .handleRecordEvent(
        event("neha.run.queued", { run: "r3", chat: "h1", bot: "b1", origin: "user" }, "8"),
      );
    flush();
    expect(fixture.chatState.runs.h1?.active).toMatchObject({
      r1: "running",
      r2: "queued",
      r3: "queued",
    });
    fixture.record().handleRecordEvent(
      event(
        "neha.run.finished",
        {
          run: "r3",
          chat: "h1",
          status: "cancelled",
          stop_cause: "user_stop",
          reply: null,
          usage: null,
          error: null,
        },
        "9",
      ),
    );
    flush();
    expect(fixture.value.stoppedActivity()).toBeNull();
    expect(fixture.value.shownActivity()?.run).toBe("r1");
    expect(fixture.value.shownActivity()?.actions.map((action) => action.action)).toContain("a1");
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

  it("stops every actionable Subagent in the snapshot after its main Run failed and clears their Cards", async () => {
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
    expect(fixture.value.canStop()).toBe(false);
    await fixture.value.workStop.stop();
    await vi.waitFor(() => {
      expect(fixture.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s1" });
      expect(fixture.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s2" });
    });
    expect(fixture.command).not.toHaveBeenCalledWith("run_stop", expect.anything());
    expect(fixture.chatState.pending.a1).toBeUndefined();
    expect(fixture.chatState.pending.a2).toBeUndefined();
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

describe("read-state hardening", () => {
  function readStateRuntime(options: {
    state?: Partial<ReturnType<typeof emptyChatState>>;
    groups?: Group[];
    boards?: string[];
    archivedConversations?: string[];
    soloContainers?: string[];
    readStateResult?: Record<string, unknown>;
    messages?: Message[];
    chats?: Chat[];
  }) {
    const readMarks: unknown[] = [];
    const readStateCalls: number[] = [];
    const command = vi.fn(async (name: string, args?: unknown) => {
      if (name === "notification_list") return { mutes: [] };
      if (name === "presence_report") return {};
      if (name === "read_state_list") {
        readStateCalls.push(readStateCalls.length + 1);
        return (
          options.readStateResult ?? {
            baseline_seq: "5",
            conversations: [],
            threads: [],
            participated_threads_complete: true,
          }
        );
      }
      if (name === "read_mark") {
        readMarks.push(args);
        const payload = args as { conversation: string; thread?: string; seq: string };
        return {
          conversation: payload.conversation,
          thread: payload.thread,
          read_seq: payload.seq,
          manual_unread: false,
        };
      }
      if (name === "read_mark_unread") {
        const payload = args as { conversation: string; thread?: string; unread: boolean };
        return {
          conversation: payload.conversation,
          thread: payload.thread,
          read_seq: "0",
          manual_unread: payload.unread,
        };
      }
      if (name === "provider_list" || name === "model_list" || name === "user_list") return [];
      if (name === "bot_list") return [];
      if (name === "chat_list") return options.chats ?? [];
      if (name === "group_list") return options.groups ?? [];
      if (name === "space_settings") return null;
      if (name === "conversation_read" || name === "chat_read") {
        return { messages: options.messages ?? [], has_more: false };
      }
      if (name === "group_show") {
        const id = (args as { group: string }).group;
        return (options.groups ?? []).find((g) => g.id === id) ?? options.groups?.[0];
      }
      if (name === "file_list" || name === "approval_list" || name === "question_list") return [];
      if (name === "bot_show") return { bot: null, computer: null };
      if (name === "vault_list") return { entries: [], requests: [] };
      return {};
    });
    const commands = {
      command,
      subscribe: vi.fn(async () => {}),
      supportsAutomations: () => true,
      supportsReadState: () => true,
    } as unknown as Commands;
    const [chatState, setChatState] = createStore({
      ...emptyChatState(),
      ...options.state,
    });
    const updateChat = vi.fn((patch: Partial<ChatState>) => {
      setChatState((draft) => {
        for (const [key, val] of Object.entries(patch)) {
          (draft as Record<string, unknown>)[key] = val;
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
        readComputers: vi.fn(async () => []),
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
        isBoardConversation: (id) => options.boards?.includes(id) ?? false,
        isArchivedConversation: (id) => options.archivedConversations?.includes(id) ?? false,
        isSoloOwnerContainer: (id) => options.soloContainers?.includes(id) ?? false,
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
    return { value, command, chatState, setChatState, record, readMarks, readStateCalls };
  }

  it("defers auto-read while tab is hidden and flushes main-stream seq on visibility return without spurious thread-only read_mark", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Team",
      created: "2026-01-01T00:00:00Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "post" },
      ],
      status: "idle",
      active_runs: [],
    };
    let visibility: DocumentVisibilityState = "hidden";
    vi.spyOn(document, "visibilityState", "get").mockImplementation(() => visibility);

    const fixture = readStateRuntime({
      groups: [group],
      state: {
        groups: [group],
        readBaselineSeq: "10",
        readSeqs: { g1: "10" },
        mainUnread: { g1: true },
        mainUnreadSeq: { g1: "15" },
        unread: { g1: true },
        unreadThreads: {
          g1: {
            t1: {
              thread: "t1",
              root_preview: "Topic",
              reply_count: 1,
              read_seq: "10",
              latest_seq: "25",
              latest_at: "2026-01-01T00:02:00Z",
              latest_author: { kind: "user", id: "u2" },
              latest_preview: "Reply",
              latest_file: false,
              latest_card: false,
              has_mention: false,
            },
          },
        },
      },
      messages: [
        {
          id: "m15",
          chat: "g1",
          author: { kind: "user", id: "u2" },
          text: "ping @u1",
          at: "2026-01-01T00:01:00Z",
          seq: "15",
          file: null,
        } as Message,
      ],
    });

    await fixture.value.selectGroup(group);
    flush();
    // Tab is hidden: must NOT clear mainUnread or emit read_mark yet.
    expect(fixture.chatState.mainUnread.g1).toBe(true);
    expect(fixture.readMarks).toHaveLength(0);
    expect(fixture.value.openReadSeq()).toBeNull();

    // Returning to visible captures openReadSeq=10 and sends read_mark(seq=15, NOT thread seq 25!).
    visibility = "visible";
    document.dispatchEvent(new Event("visibilitychange"));
    flush();
    expect(fixture.value.openReadSeq()).toEqual({ conversation: "g1", readSeq: "10" });
    expect(fixture.chatState.mainUnread.g1).toBeUndefined();
    expect(fixture.readMarks).toEqual([{ conversation: "g1", seq: "15" }]);

    // Another visibilitychange with only unread Thread t1 (no main unread) sends ZERO read_mark!
    document.dispatchEvent(new Event("visibilitychange"));
    flush();
    expect(fixture.readMarks).toHaveLength(1);
  });

  it("gates Group main-stream auto-read on groupStreamVisible and flushes on return to stream", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Solo",
      created: "2026-01-01T00:00:00Z",
      members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
      status: "idle",
      active_runs: [],
    };
    const fixture = readStateRuntime({
      groups: [group],
      state: { groups: [group], activeGroup: group, readBaselineSeq: "10", readSeqs: { g1: "10" } },
    });

    // User switches Group view to Threads/Board/Canvas -> stream hidden.
    fixture.value.onGroupStreamVisibleChange(false);
    fixture.record.handleRecordEvent(
      event("neha.message.added", { chat: "g1", message: "m12", text: "new root" }, "12", {
        kind: "bot",
        id: "b1",
      }),
    );
    flush();
    expect(fixture.chatState.mainUnread.g1).toBe(true);
    expect(fixture.readMarks).toHaveLength(0);

    // Returning to main stream flushes main-stream read at seq 12.
    fixture.value.onGroupStreamVisibleChange(true);
    flush();
    expect(fixture.chatState.mainUnread.g1).toBeUndefined();
    expect(fixture.readMarks).toEqual([{ conversation: "g1", seq: "12" }]);
  });

  it("uses seeded participated_threads to avoid dropping replies and suppress background read_state_list thundering herd", async () => {
    vi.useFakeTimers();
    const group: Group = {
      id: "g-shared",
      owner: "u2",
      name: "Team",
      created: "2026-01-01T00:00:00Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "post" },
        { member: { kind: "user", id: "u2" }, role: "manage" },
      ],
      status: "idle",
      active_runs: [],
    };
    const fixture = readStateRuntime({
      groups: [group],
      state: {
        groups: [group],
        activeGroup: group,
        // Root authored by u2 is ALREADY loaded on screen; u1 previously replied.
        messages: [
          {
            id: "t-joined",
            chat: "g-shared",
            author: { kind: "user", id: "u2" },
            text: "u2 root",
            at: "2026-01-01T00:00:00Z",
            seq: "10",
            file: null,
          } as Message,
        ],
      },
      readStateResult: {
        baseline_seq: "10",
        conversations: [
          {
            conversation: "g-shared",
            read_seq: "10",
            manual_unread: false,
            has_unread: false,
            has_main_unread: false,
            has_mention: false,
            unread_threads: [],
            participated_threads: ["t-joined"],
          },
        ],
        threads: [],
        participated_threads_complete: true,
      },
    });

    await fixture.value.loadReadState();
    expect(fixture.readStateCalls).toHaveLength(1);

    // Reply in participated thread marks unread immediately even though rootMsg is authored by u2.
    fixture.record.handleRecordEvent(
      event(
        "neha.message.added",
        {
          chat: "g-shared",
          message: "r1",
          text: "reply to joined thread",
          thread_id: "t-joined",
          reply_to: "t-joined",
        },
        "15",
        { kind: "user", id: "u2" },
      ),
    );
    flush();
    expect(fixture.chatState.unreadThreads["g-shared"]?.["t-joined"]?.latest_preview).toBe(
      "reply to joined thread",
    );

    // Reply in an UNRELATED background thread triggers ZERO read_state_list refreshes!
    fixture.record.handleRecordEvent(
      event(
        "neha.message.added",
        {
          chat: "g-shared",
          message: "r2",
          text: "unrelated chatter",
          thread_id: "t-other",
          reply_to: "t-other",
        },
        "16",
        { kind: "user", id: "u2" },
      ),
    );
    vi.advanceTimersByTime(500);
    flush();
    expect(fixture.readStateCalls).toHaveLength(1);
    expect(fixture.chatState.unreadThreads["g-shared"]?.["t-other"]).toBeUndefined();
  });

  it("awaits loadReadState before initial selectConversation so openReadSeq divider is preserved", async () => {
    const chat: Chat = {
      id: "c1",
      bot: "b1",
      owner: "u1",
      status: "idle",
      active_run: null,
    } as Chat;
    const fixture = readStateRuntime({
      chats: [chat],
      readStateResult: {
        baseline_seq: "10",
        conversations: [
          {
            conversation: "c1",
            read_seq: "10",
            manual_unread: false,
            has_unread: true,
            has_main_unread: true,
            latest_main_unread_seq: "15",
            has_mention: false,
            unread_threads: [],
          },
        ],
        threads: [],
        participated_threads_complete: true,
      },
      messages: [
        {
          id: "m15",
          chat: "c1",
          author: { kind: "bot", id: "b1" },
          text: "new message",
          at: "2026-01-01T00:01:00Z",
          seq: "15",
          file: null,
        } as Message,
      ],
    });

    await fixture.record.loadWorkspace(true);
    flush();
    expect(fixture.value.openReadSeq()).toEqual({ conversation: "c1", readSeq: "10" });
    expect(fixture.readMarks).toEqual([{ conversation: "c1", seq: "15" }]);
  });

  it("excludes archived Groups/Boards and muted scopes from hasDirectUnread and suppresses duplicate read_mark RPCs", async () => {
    const archivedGroup: Group = {
      id: "g-arch",
      owner: "u1",
      name: "Archived",
      archived: true,
      created: "2026-01-01T00:00:00Z",
      members: [],
      status: "idle",
      active_runs: [],
    };
    const activeChat = {
      id: "c1",
      bot: "b1",
      owner: "u1",
      status: "idle",
      active_run: null,
    } as Chat;
    const fixture = readStateRuntime({
      groups: [archivedGroup],
      boards: ["board-arch"],
      archivedConversations: ["board-arch"],
      state: {
        groups: [archivedGroup],
        chats: [activeChat],
        unread: { "g-arch": true, "board-arch": true },
      },
    });
    flush();
    expect(fixture.value.hasDirectUnread()).toBe(false);

    // Unread active chat turns hasDirectUnread on until muted.
    fixture.setChatState((draft) => {
      draft.unread.c1 = true;
    });
    flush();
    expect(fixture.value.hasDirectUnread()).toBe(true);

    fixture.record.handleRecordEvent(
      event(
        "neha.notification.muted",
        { user: "u1", scope: { kind: "bot", bot: "b1" }, muted: true },
        "20",
      ),
    );
    flush();
    expect(fixture.value.hasDirectUnread()).toBe(false);

    // Duplicate markConversationRead at same or older seq suppresses redundant RPC.
    fixture.value.markConversationRead("c1", "30");
    fixture.value.markConversationRead("c1", "30");
    fixture.value.markConversationRead("c1", "25");
    expect(fixture.readMarks).toEqual([{ conversation: "c1", seq: "30" }]);
    // Manual unread clears suppression so next markConversationRead persists.
    fixture.value.setManualUnread("c1", true);
    fixture.value.markConversationRead("c1", "30");
    expect(fixture.readMarks).toHaveLength(2);
  });

  it("re-sends read_mark after reconnect snapshot sets manual_unread even when optimistic open cleared it first", async () => {
    const fixture = readStateRuntime({
      readStateResult: {
        baseline_seq: "10",
        conversations: [
          {
            conversation: "c1",
            read_seq: "100",
            manual_unread: true,
            has_unread: true,
            has_main_unread: false,
            has_mention: false,
            unread_threads: [],
          },
        ],
        threads: [],
        participated_threads_complete: true,
      },
    });

    // Previously sent read_mark at seq 100 in this session.
    fixture.value.markConversationRead("c1", "100");
    expect(fixture.readMarks).toEqual([{ conversation: "c1", seq: "100" }]);

    // Reconnect snapshot reports manual_unread=true at read_seq=100.
    await fixture.value.loadReadState();
    flush();
    expect(fixture.chatState.manualUnread.c1).toBe(true);

    // Optimistic open calls markConversationRead("c1") without seq, then
    // post-read calls markConversationRead("c1", "100"): must still send read_mark!
    fixture.value.markConversationRead("c1");
    fixture.value.markConversationRead("c1", "100");
    expect(fixture.readMarks).toEqual([
      { conversation: "c1", seq: "100" },
      { conversation: "c1", seq: "100" },
    ]);
  });

  it("preserves live thread participation recorded while read_state_list is in flight", async () => {
    const group: Group = {
      id: "g-race",
      owner: "u2",
      name: "Team",
      created: "2026-01-01T00:00:00Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "post" },
        { member: { kind: "user", id: "u2" }, role: "manage" },
      ],
      status: "idle",
      active_runs: [],
    };
    let resolveReadState!: (value: Record<string, unknown>) => void;
    const fixture = readStateRuntime({
      groups: [group],
      state: { groups: [group] },
    });
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "read_state_list") {
        return new Promise<Record<string, unknown>>((resolve) => {
          resolveReadState = resolve;
        });
      }
      return {};
    });

    // Start read_state_list in flight.
    const loadPromise = fixture.value.loadReadState();

    // While in flight, user starts a new Thread `t_new`.
    fixture.record.handleRecordEvent(
      event(
        "neha.message.added",
        { chat: "g-race", message: "t_new", text: "new topic from u1" },
        "20",
        { kind: "user", id: "u1" },
      ),
    );

    // Snapshot from before `t_new` arrives with participated_threads_complete=true.
    resolveReadState({
      baseline_seq: "10",
      conversations: [
        {
          conversation: "g-race",
          read_seq: "10",
          manual_unread: false,
          has_unread: false,
          has_main_unread: false,
          has_mention: false,
          unread_threads: [],
          participated_threads: [],
        },
      ],
      threads: [],
      participated_threads_complete: true,
    });
    await loadPromise;
    flush();

    // A live reply from u2 in `t_new` must still mark unreadThreads["g-race"]["t_new"].
    fixture.record.handleRecordEvent(
      event(
        "neha.message.added",
        {
          chat: "g-race",
          message: "r_new",
          text: "reply on t_new",
          thread_id: "t_new",
          reply_to: "t_new",
        },
        "21",
        { kind: "user", id: "u2" },
      ),
    );
    flush();
    expect(fixture.chatState.unreadThreads["g-race"]?.t_new?.latest_preview).toBe("reply on t_new");
  });

  it("defers Group unread clearing until conversation_read so opening on Threads/Board keeps local and server unread aligned", async () => {
    const group: Group = {
      id: "g-board",
      owner: "u1",
      name: "Team",
      created: "2026-01-01T00:00:00Z",
      members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
      status: "idle",
      active_runs: [],
    };
    const fixture = readStateRuntime({
      groups: [group],
      state: {
        groups: [group],
        readBaselineSeq: "10",
        readSeqs: { "g-board": "10" },
        mainUnread: { "g-board": true },
        mainUnreadSeq: { "g-board": "15" },
        manualUnread: { "g-board": true },
        unread: { "g-board": true },
      },
      messages: [
        {
          id: "m15",
          chat: "g-board",
          author: { kind: "bot", id: "b1" },
          text: "unread root",
          at: "2026-01-01T00:01:00Z",
          seq: "15",
          file: null,
        } as Message,
      ],
    });
    const baseImpl = fixture.command.getMockImplementation();
    fixture.command.mockImplementation(async (name: string, args?: unknown) => {
      if (name === "conversation_read") {
        // Simulate ChatView's effect reporting non-stream view (Board/Threads)
        // while `conversation_read` is in flight.
        fixture.value.onGroupStreamVisibleChange(false);
      }
      return baseImpl ? baseImpl(name, args) : {};
    });

    await fixture.value.selectGroup(group);
    flush();
    // Both local unread flags and server read_mark stay untouched while on non-stream view.
    expect(fixture.chatState.mainUnread["g-board"]).toBe(true);
    expect(fixture.chatState.manualUnread["g-board"]).toBe(true);
    expect(fixture.readMarks).toHaveLength(0);

    // Switching back to Stream flushes both local unread and server read_mark.
    fixture.value.onGroupStreamVisibleChange(true);
    flush();
    expect(fixture.chatState.mainUnread["g-board"]).toBeUndefined();
    expect(fixture.chatState.manualUnread["g-board"]).toBeUndefined();
    expect(fixture.readMarks).toEqual([{ conversation: "g-board", seq: "15" }]);
  });
});

describe("the runtime's overlapping refresh ordering", () => {
  const group: Group = {
    id: "g1",
    owner: "u1",
    name: "Project",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
  };

  function msg(id: string, seq: string, text: string): Message {
    return {
      id,
      chat: "g1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text,
      at: `2026-01-01T00:00:0${seq}.000Z`,
      seq,
      run: null,
      file: null,
    } as Message;
  }

  function file(id: string, name: string): FileSummary {
    return {
      id,
      chat: "g1",
      name,
      media_type: "text/plain",
      size: 4,
      at: "2026-01-01T00:00:01.000Z",
    } as FileSummary;
  }

  it("drops stale parts when an older full refresh resolves after newer full and scoped refreshes", async () => {
    vi.useFakeTimers();
    const fixture = runtime({
      state: { groups: [group], activeGroup: group },
    });

    let resolveOlderMessages!: (value: { messages: Message[]; has_more: boolean }) => void;
    let resolveOlderFiles!: (value: FileSummary[]) => void;
    let readCall = 0;
    let fileCall = 0;

    const baseImpl = fixture.command.getMockImplementation();
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "conversation_read") {
        readCall += 1;
        if (readCall === 1) {
          return new Promise<{ messages: Message[]; has_more: boolean }>((resolve) => {
            resolveOlderMessages = resolve;
          });
        }
        return {
          messages: [msg("m1", "1", "first"), msg("m2", "2", "newest")],
          has_more: false,
        };
      }
      if (name === "file_list") {
        fileCall += 1;
        if (fileCall === 1) {
          return new Promise<FileSummary[]>((resolve) => {
            resolveOlderFiles = resolve;
          });
        }
        if (fileCall === 2) return [file("f1", "v1.txt")];
        return [file("f1", "v1.txt"), file("f2", "v2.txt")];
      }
      return baseImpl ? baseImpl(name) : {};
    });

    const olderFull = fixture.value.refreshConversation();
    // Newer full refresh completes while the older full refresh is still pending.
    await fixture.value.refreshConversation();
    flush();
    expect(fixture.chatState.messages.map((item) => item.id)).toEqual(["m1", "m2"]);
    expect(Object.keys(fixture.chatState.files).sort()).toEqual(["f1"]);

    // A scoped `{ files: true }` refresh (Group Thread reply carrying a File)
    // advances only the files ticket and lands f2.
    fixture.record().handleRecordEvent(
      event("neha.message.added", {
        chat: "g1",
        message: "r1",
        thread_id: "m1",
        reply_to: "m1",
        text: "",
        file: "f2",
      }),
    );
    await vi.advanceTimersByTimeAsync(60);
    flush();
    expect(Object.keys(fixture.chatState.files).sort()).toEqual(["f1", "f2"]);

    // Now the older full refresh resolves with stale messages and files.
    resolveOlderMessages({ messages: [msg("m1", "1", "first")], has_more: false });
    resolveOlderFiles([file("f0", "stale.txt")]);
    await olderFull;
    flush();

    expect(fixture.chatState.messages.map((item) => item.id)).toEqual(["m1", "m2"]);
    expect(Object.keys(fixture.chatState.files).sort()).toEqual(["f1", "f2"]);
  });
});

describe("the runtime's approval wait boundary", () => {
  it("marks the action that waited for an approval and keeps the mark through its finish", async () => {
    const live = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "working",
      active_run: "r1",
      plan: null,
    } as unknown as Chat;
    const fixture = runtime({
      state: { chats: [live], activeChat: live, runs: { h1: { active: {}, last: null } } },
    });
    await fixture.value.selectChat(live);
    flush();
    fixture
      .record()
      .handleRecordEvent(event("neha.run.started", { run: "r1", chat: "h1", bot: "b1" }, "5"));
    flush();
    fixture.record().handleRecordEvent(
      event(
        "neha.approval.requested",
        {
          approval: "ap1",
          run: "r1",
          bot: "b1",
          chat: "h1",
          acting: "u1",
          action: "a1",
          index: 0,
          step: 1,
          call: "call1",
          tool: "app_act",
          computer: "c1",
          arguments: { actions: [{ kind: "click" }] },
          summary: "整理日志",
          reason: "rule",
          ambiguous: false,
          rule: null,
          lasting_scope: null,
          cwd: null,
          path_style: "posix",
          cautions: [],
          handoff: false,
          expires_at: null,
        },
        "6",
      ),
    );
    flush();
    fixture
      .record()
      .handleRecordEvent(
        event(
          "neha.approval.decided",
          { approval: "ap1", run: "r1", allow: true, lasting: false, user: "u1", rule: null },
          "7",
          { kind: "user", id: "u1" },
        ),
      );
    flush();
    fixture.record().handleRecordEvent(
      event(
        "neha.action.started",
        {
          run: "r1",
          step: 1,
          action: "a1",
          tool: "app_act",
          server: null,
          computer: "c1",
          arguments: { actions: [{ kind: "click" }] },
        },
        "8",
      ),
    );
    flush();
    expect(fixture.value.activity()?.actions.find((entry) => entry.action === "a1")?.waited).toBe(
      true,
    );
    fixture.record().handleRecordEvent(
      event(
        "neha.action.finished",
        {
          run: "r1",
          step: 1,
          action: "a1",
          tool: "app_act",
          server: null,
          status: "succeeded",
          output: "",
          truncated: false,
          omitted_bytes: 0,
          error: null,
          image: null,
        },
        "9",
      ),
    );
    flush();
    expect(fixture.value.activity()?.actions.find((entry) => entry.action === "a1")).toMatchObject({
      action: "a1",
      status: "succeeded",
      waited: true,
    });
  });
});

describe("the runtime's Conversation load state", () => {
  const bot = { id: "b1", owner: "u1", name: "Beta", computer: "c1", chat: "ch1" } as Bot;
  const chat: Chat = {
    id: "h1",
    bot: "b1",
    owner: "u1",
    status: "idle",
    active_run: null,
    bot_usable: true,
  } as Chat;
  const other: Chat = { ...chat, id: "h2" } as Chat;

  it("prefills activeBot and marks a failed cold read failed without an empty chat", async () => {
    const fixture = runtime({ state: { chats: [chat], bots: [bot] } });
    const original = fixture.command.getMockImplementation();
    fixture.command.mockImplementation(async (name: string, args?: unknown) => {
      if (name === "chat_read") throw new Error("offline");
      return original ? original(name) : [];
    });
    await fixture.value.selectChat(chat);
    expect(fixture.chatState.conversationLoadState).toBe("failed");
    expect(fixture.chatState.conversationLoaded).toBe(false);
    expect(fixture.chatState.activeBot?.id).toBe("b1");

    // Retrying from failed is not blocked by the ready no-op, and lands ready.
    fixture.command.mockImplementation(original!);
    await fixture.value.selectChat(chat);
    expect(fixture.chatState.conversationLoadState).toBe("ready");
    expect(fixture.chatState.conversationLoaded).toBe(true);
    expect(fixture.chatState.activeBot?.id).toBe("b1");
  });

  it("treats re-selecting the ready Conversation as a no-op", async () => {
    const fixture = runtime({ state: { chats: [chat], bots: [bot] } });
    await fixture.value.selectChat(chat);
    const reads = fixture.command.mock.calls.filter(([name]) => name === "chat_read").length;
    await fixture.value.selectChat(chat);
    expect(fixture.command.mock.calls.filter(([name]) => name === "chat_read")).toHaveLength(reads);
    expect(fixture.chatState.conversationLoadState).toBe("ready");
  });

  it("settles failed when the synchronous reset section throws", async () => {
    const fixture = runtime({
      state: { chats: [chat], bots: [bot] },
      boardCheckThrows: true,
    });
    await fixture.value.selectChat(chat);
    expect(fixture.chatState.conversationLoadState).toBe("failed");
    expect(fixture.chatState.conversationLoaded).toBe(false);
    expect(fixture.chatState.activeBot?.id).toBe("b1");
  });

  it("wakes a backing-off socket and re-reads the failed Conversation on retry", async () => {
    const fixture = runtime({ state: { chats: [chat], bots: [bot] } });
    const original = fixture.command.getMockImplementation()!;
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "chat_read") throw new Error("offline");
      return original(name);
    });
    await fixture.value.selectChat(chat);
    expect(fixture.chatState.conversationLoadState).toBe("failed");
    const reconnectNow = vi.fn();
    Object.assign(fixture.commands as unknown as Record<string, unknown>, { reconnectNow });
    fixture.command.mockImplementation(original);
    await fixture.value.retryConversation();
    expect(reconnectNow).toHaveBeenCalledTimes(1);
    expect(fixture.chatState.conversationLoadState).toBe("ready");
  });

  it("ignores a stale selection's late failure and keeps the newer Conversation ready", async () => {
    let rejectFirst!: (reason: Error) => void;
    const fixture = runtime({ state: { chats: [chat, other], bots: [bot] } });
    const original = fixture.command.getMockImplementation();
    let firstReadStarted!: () => void;
    const started = new Promise<void>((resolve) => {
      firstReadStarted = resolve;
    });
    fixture.command.mockImplementation((name: string, args?: unknown) => {
      if (name === "chat_read" && (args as { chat?: string } | undefined)?.chat === "h1") {
        firstReadStarted();
        return new Promise((_resolve, reject) => {
          rejectFirst = reject;
        });
      }
      return original ? original(name) : Promise.resolve([]);
    });
    const first = fixture.value.selectChat(chat);
    await started;
    await fixture.value.selectChat(other);
    expect(fixture.chatState.conversationLoadState).toBe("ready");
    expect(fixture.chatState.activeChat?.id).toBe("h2");
    rejectFirst(new Error("late failure"));
    await first;
    expect(fixture.chatState.conversationLoadState).toBe("ready");
    expect(fixture.chatState.activeChat?.id).toBe("h2");
  });
});

describe("the runtime's layered Conversation reads", () => {
  const bot = { id: "b1", owner: "u1", name: "Beta", computer: "c1", chat: "ch1" } as Bot;
  const chat: Chat = {
    id: "h1",
    bot: "b1",
    owner: "u1",
    status: "idle",
    active_run: null,
    bot_usable: true,
  } as Chat;
  const message = {
    id: "m1",
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "hello",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run: null,
    file: null,
  } as Message;

  it("publishes the core Messages before auxiliary reads settle and tolerates their failure", async () => {
    const fixture = runtime({
      state: { chats: [chat], bots: [bot] },
      messages: [message],
    });
    const original = fixture.command.getMockImplementation()!;
    let rejectFile!: (reason: Error) => void;
    const pendingFile = new Promise<never>((_resolve, reject) => {
      rejectFile = reject;
    });
    const approval = {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "ls",
      reason: "first_use_local",
      rule: null,
    } as Approval;
    fixture.command.mockImplementation(((name: string) => {
      if (name === "chat_read") return Promise.resolve({ messages: [message], has_more: false });
      if (name === "file_list") return pendingFile;
      if (name === "approval_list") return Promise.resolve([approval]);
      if (name === "bot_show") return Promise.reject(new Error("bot_show timeout"));
      if (name === "question_list") return Promise.resolve(null);
      if (name === "vault_list") return Promise.resolve({ entries: [], requests: [] });
      return original(name);
    }) as never);

    const pending = fixture.value.selectChat(chat);
    await vi.waitFor(() => expect(fixture.chatState.conversationLoadState).toBe("ready"));
    expect(fixture.chatState.conversationLoaded).toBe(true);
    expect(fixture.chatState.messages.map((row) => row.id)).toEqual(["m1"]);
    expect(fixture.chatState.activeBot?.id).toBe("b1");

    rejectFile(new Error("file_list timeout"));
    await pending;
    expect(fixture.chatState.conversationLoadState).toBe("ready");
    expect(fixture.chatState.conversationAuxDegraded).toBe(true);
    expect(fixture.chatState.approvals.map((card) => card.approval)).toEqual(["a1"]);
    expect(fixture.chatState.files).toEqual({});
  });

  it("keeps a core read failure failed even when auxiliary reads succeed", async () => {
    const fixture = runtime({ state: { chats: [chat], bots: [bot] } });
    const original = fixture.command.getMockImplementation()!;
    fixture.command.mockImplementation((name: string) => {
      if (name === "chat_read") return Promise.reject(new Error("offline"));
      return original(name);
    });
    await fixture.value.selectChat(chat);
    expect(fixture.chatState.conversationLoadState).toBe("failed");
    expect(fixture.chatState.conversationLoaded).toBe(false);
    expect(fixture.chatState.activeBot?.id).toBe("b1");
  });

  it("publishes the Messages before a slow run_show restores the activity card", async () => {
    const working = { ...chat, status: "working", active_run: "r1" } as Chat;
    let resolveRun!: (view: RunView) => void;
    const pendingRun = new Promise<RunView>((resolve) => {
      resolveRun = resolve;
    });
    const fixture = runtime({
      state: { chats: [working], bots: [bot] },
      messages: [message],
      runShow: pendingRun as unknown as RunView,
    });
    const pending = fixture.value.selectChat(working);
    await vi.waitFor(() => expect(fixture.chatState.conversationLoadState).toBe("ready"));
    expect(fixture.chatState.messages.map((row) => row.id)).toEqual(["m1"]);
    expect(fixture.chatState.conversationLoaded).toBe(true);
    await pending;
    expect(fixture.value.shownActivity()).toBeNull();
    resolveRun({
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
      window_previews: [],
    } as unknown as RunView);
    await vi.waitFor(() => expect(fixture.value.shownActivity()?.run).toBe("r1"));
    expect(fixture.chatState.conversationLoadState).toBe("ready");
  });

  it("turns a core read that misses fifteen seconds into the failed state", async () => {
    vi.useFakeTimers();
    try {
      const fixture = runtime({ state: { chats: [chat], bots: [bot] } });
      const original = fixture.command.getMockImplementation()!;
      let resolveRead!: (value: unknown) => void;
      fixture.command.mockImplementation(((name: string) => {
        if (name === "chat_read") {
          return new Promise<unknown>((resolve) => {
            resolveRead = resolve;
          });
        }
        return original(name);
      }) as never);
      const pending = fixture.value.selectChat(chat);
      await vi.advanceTimersByTimeAsync(14_999);
      expect(fixture.chatState.conversationLoadState).toBe("loading");
      await vi.advanceTimersByTimeAsync(1);
      await pending;
      expect(fixture.chatState.conversationLoadState).toBe("failed");
      expect(fixture.chatState.conversationLoaded).toBe(false);
      resolveRead({ messages: [message], has_more: false });
      await vi.advanceTimersByTimeAsync(0);
      expect(fixture.chatState.conversationLoadState).toBe("failed");
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("the runtime's conversation cache lifecycle", () => {
  it("hydrates a cached Chat immediately and clears it on session reset", async () => {
    const first = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const second = {
      id: "h2",
      owner: "u1",
      bot: "b2",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const m1 = {
      id: "m1",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      text: "hello",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: null,
      file: null,
    } as Message;
    const { value, chatState } = runtime({
      state: { chats: [first, second] },
      messages: [m1],
    });
    await value.selectChat(first);
    expect(chatState.conversationLoadState).toBe("ready");
    await value.selectChat(second);

    const hot = value.selectChat(first);
    flush();
    expect(chatState.conversationLoadState).toBe("ready");
    expect(chatState.messages.map((message) => message.id)).toEqual(["m1"]);
    await hot;
    flush();
    expect(chatState.conversationLoadState).toBe("ready");

    value.resetSession();
    flush();
    expect(chatState.conversationLoadState).toBe("idle");
    const cold = value.selectChat(first);
    flush();
    expect(chatState.conversationLoadState).toBe("loading");
    await cold;
    flush();
    expect(chatState.conversationLoadState).toBe("ready");
  });

  it("keeps the snapshot on backToList and hydrates it on re-entry", async () => {
    const first = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const second = {
      id: "h2",
      owner: "u1",
      bot: "b2",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const m1 = {
      id: "m1",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      text: "hello",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: null,
      file: null,
    } as Message;
    const { value, chatState } = runtime({
      state: { chats: [first, second] },
      messages: [m1],
    });
    await value.selectChat(first);
    value.backToList();
    flush();
    expect(chatState.activeChat).toBeNull();
    expect(chatState.conversationLoadState).toBe("idle");

    const hot = value.selectChat(first);
    flush();
    expect(chatState.conversationLoadState).toBe("ready");
    expect(chatState.messages.map((message) => message.id)).toEqual(["m1"]);
    await hot;
    flush();
    expect(chatState.conversationLoadState).toBe("ready");
  });

  it("evicts a Group's cached Threads when an active hot refresh loses access even if refreshGroups fails", async () => {
    vi.useFakeTimers();
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Project",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    };
    const chat: Chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const fixture = runtime({
      state: { groups: [group], chats: [chat] },
      groups: [group],
    });
    const original = fixture.command.getMockImplementation()!;
    let refuse = false;
    let failGroups = false;
    let groupReads = 0;
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "group_show") return group as never;
      if (name === "group_list" && failGroups) {
        groupReads += 1;
        throw new Error("group_list unavailable");
      }
      if (name === "conversation_read" && refuse) {
        throw new ProtocolError("forbidden", "no access");
      }
      return original(name);
    });

    await fixture.value.selectGroup(group);
    await fixture.value.selectChat(chat);
    fixture.value.threadCache.saveGroup("g1", { summaries: [], tasks: [] });
    fixture.value.threadCache.saveThread("g1", "t1", {
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
    });

    refuse = true;
    failGroups = true;
    await fixture.value.selectGroup(group);
    await vi.advanceTimersByTimeAsync(60);
    flush();
    expect(groupReads).toBeGreaterThan(0);
    expect(fixture.chatState.conversationLoadState).toBe("failed");
    expect(fixture.value.threadCache.getGroup("g1")).toBeUndefined();
    expect(fixture.value.threadCache.getThread("g1", "t1")).toBeUndefined();
  });

  it("evicts a no-longer-active Conversation's cached Threads when its hot refresh loses access", async () => {
    const first = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const second = {
      id: "h2",
      owner: "u1",
      bot: "b2",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const fixture = runtime({ state: { chats: [first, second] } });
    await fixture.value.selectChat(first);
    await fixture.value.selectChat(second);
    fixture.value.threadCache.saveGroup("h1", { summaries: [], tasks: [] });
    fixture.value.threadCache.saveThread("h1", "t1", {
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    fixture.value.threadCache.saveThread("h2", "t2", {
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
    });

    const original = fixture.command.getMockImplementation()!;
    let loseAccess = false;
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "chat_read" && loseAccess) {
        loseAccess = false;
        fixture.setChatState((draft) => {
          draft.activeChat = second;
        });
        throw new ProtocolError("not_found", "gone");
      }
      return original(name);
    });

    loseAccess = true;
    await fixture.value.selectChat(first);
    expect(fixture.value.threadCache.getGroup("h1")).toBeUndefined();
    expect(fixture.value.threadCache.getThread("h1", "t1")).toBeUndefined();
    expect(fixture.value.threadCache.getThread("h2", "t2")).toBeDefined();
  });
});

describe("the runtime's one-time Composer focus request", () => {
  it("sets and consumes the request only when asked, and clears it on navigation", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const other = {
      id: "h2",
      owner: "u1",
      bot: "b2",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const bot = {
      id: "b1",
      owner: "u1",
      name: "Scout",
      primary: true,
      chat: "h1",
      computer: "c1",
    } as unknown as Bot;
    const [view, setViewSignal] = createSignal<ChatView>("chats");
    const [settingsOpen, setSettingsOpen] = createSignal(false);
    const [searchOpen, setSearchOpen] = createSignal(false);
    const fixture = runtime({
      state: {
        bots: [bot],
        chats: [chat, other],
        activeChat: chat,
        conversationLoadState: "ready",
        conversationLoaded: true,
      },
      view,
      settingsOpen,
      searchOpen,
      setView: (next) => setViewSignal(next),
    });

    // An ordinary open leaves no focus intent behind.
    await fixture.value.openBotChat(bot);
    expect(fixture.value.composerFocus()).toBeNull();

    await fixture.value.openBotChat(bot, { focusComposer: true });
    const first = fixture.value.composerFocus();
    expect(first).toEqual({ chat: "h1", request: 1 });
    flush(() => fixture.value.consumeComposerFocus(first!.request));
    expect(fixture.value.composerFocus()).toBeNull();

    // Switching to another Conversation clears the pending request.
    await fixture.value.openBotChat(bot, { focusComposer: true });
    expect(fixture.value.composerFocus()).not.toBeNull();
    await fixture.value.selectChat(other);
    flush();
    expect(fixture.value.composerFocus()).toBeNull();

    // Returning to the list clears it too.
    flush(() =>
      fixture.setChatState((draft) => {
        draft.activeChat = chat;
        draft.activeGroup = null;
        draft.conversationLoadState = "ready";
        draft.conversationLoaded = true;
      }),
    );
    await fixture.value.openBotChat(bot, { focusComposer: true });
    expect(fixture.value.composerFocus()).not.toBeNull();
    flush(() => fixture.value.backToList());
    expect(fixture.value.composerFocus()).toBeNull();

    // Opening another shell layer clears it, and a later return to the Chat
    // cannot replay the stale focus request.
    flush(() =>
      fixture.setChatState((draft) => {
        draft.activeChat = chat;
        draft.conversationLoadState = "ready";
      }),
    );
    await fixture.value.openBotChat(bot, { focusComposer: true });
    expect(fixture.value.composerFocus()).not.toBeNull();
    flush(() => setViewSignal("all-tasks"));
    expect(fixture.value.composerFocus()).toBeNull();
    flush(() => setViewSignal("chats"));
    expect(fixture.value.composerFocus()).toBeNull();

    flush(() =>
      fixture.setChatState((draft) => {
        draft.activeChat = chat;
        draft.conversationLoadState = "ready";
      }),
    );
    await fixture.value.openBotChat(bot, { focusComposer: true });
    expect(fixture.value.composerFocus()).not.toBeNull();
    flush(() => setSettingsOpen(true));
    expect(fixture.value.composerFocus()).toBeNull();
    flush(() => setSearchOpen(true));
    expect(fixture.value.composerFocus()).toBeNull();
  });

  it("drops a late request when another layer opened while the Chat was still reading", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const bot = {
      id: "b1",
      owner: "u1",
      name: "Scout",
      primary: true,
      chat: "h1",
      computer: "c1",
    } as unknown as Bot;
    const [settingsOpen, setSettingsOpen] = createSignal(false);
    const fixture = runtime({
      state: { bots: [bot], chats: [chat], activeChat: null },
      settingsOpen,
    });
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const original = fixture.command.getMockImplementation()!;
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "chat_read") await held;
      return original(name);
    });

    const opening = fixture.value.openBotChat(bot, { focusComposer: true });
    await vi.waitFor(() =>
      expect(fixture.command).toHaveBeenCalledWith("chat_read", expect.anything()),
    );
    flush(() => setSettingsOpen(true));
    release();
    await opening;
    flush();
    expect(fixture.value.composerFocus()).toBeNull();
  });

  it("drops a late request when Settings opens and closes while the Chat was still reading", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const bot = {
      id: "b1",
      owner: "u1",
      name: "Scout",
      primary: true,
      chat: "h1",
      computer: "c1",
    } as unknown as Bot;
    const [settingsOpen, setSettingsOpen] = createSignal(false);
    const fixture = runtime({
      state: { bots: [bot], chats: [chat], activeChat: null },
      settingsOpen,
    });
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const original = fixture.command.getMockImplementation()!;
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "chat_read") await held;
      return original(name);
    });

    const opening = fixture.value.openBotChat(bot, { focusComposer: true });
    await vi.waitFor(() =>
      expect(fixture.command).toHaveBeenCalledWith("chat_read", expect.anything()),
    );
    flush(() => setSettingsOpen(true));
    flush(() => setSettingsOpen(false));
    release();
    await opening;
    flush();
    expect(fixture.value.composerFocus()).toBeNull();
  });

  it("drops a late request when a same-Chat selectChat with an approval focus replaces it", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const bot = {
      id: "b1",
      owner: "u1",
      name: "Scout",
      primary: true,
      chat: "h1",
      computer: "c1",
    } as unknown as Bot;
    const fixture = runtime({ state: { bots: [bot], chats: [chat], activeChat: null } });
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const original = fixture.command.getMockImplementation()!;
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "chat_read") await held;
      return original(name);
    });

    const opening = fixture.value.openBotChat(bot, { focusComposer: true });
    await vi.waitFor(() =>
      expect(fixture.command).toHaveBeenCalledWith("chat_read", expect.anything()),
    );
    const replaced = fixture.value.selectChat(chat, "a1");
    release();
    await Promise.all([opening, replaced]);
    flush();
    expect(fixture.value.composerFocus()).toBeNull();
  });

  it("requests Composer focus on a hot cached open before auxiliary reads settle", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const bot = {
      id: "b1",
      owner: "u1",
      name: "Scout",
      primary: true,
      chat: "h1",
      computer: "c1",
    } as unknown as Bot;
    const fixture = runtime({ state: { bots: [bot], chats: [chat], activeChat: null } });
    await fixture.value.selectChat(chat);
    fixture.value.backToList();
    flush();
    let releaseRead!: () => void;
    let releaseAux!: () => void;
    const heldRead = new Promise<void>((resolve) => {
      releaseRead = resolve;
    });
    const heldAux = new Promise<void>((resolve) => {
      releaseAux = resolve;
    });
    const original = fixture.command.getMockImplementation()!;
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "chat_read") await heldRead;
      if (name === "file_list") await heldAux;
      return original(name);
    });

    const opening = fixture.value.openBotChat(bot, { focusComposer: true });
    await vi.waitFor(() =>
      expect(fixture.command).toHaveBeenCalledWith("chat_read", expect.anything()),
    );
    await vi.waitFor(() =>
      expect(fixture.command).toHaveBeenCalledWith("file_list", expect.anything()),
    );
    await vi.waitFor(() => expect(fixture.value.composerFocus()).not.toBeNull());
    const first = fixture.value.composerFocus()!;
    flush(() => fixture.value.consumeComposerFocus(first.request));
    expect(fixture.value.composerFocus()).toBeNull();
    releaseRead();
    await settleMicrotasks();
    expect(fixture.value.composerFocus()).toBeNull();
    releaseAux();
    await opening;
    flush();
    expect(fixture.value.composerFocus()).toBeNull();
  });

  it("drops a late request when the Board inbox opened and closed while reading", async () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const bot = {
      id: "b1",
      owner: "u1",
      name: "Scout",
      primary: true,
      chat: "h1",
      computer: "c1",
    } as unknown as Bot;
    const [overlayOpen, setOverlayOpen] = createSignal(false);
    const fixture = runtime({
      state: { bots: [bot], chats: [chat], activeChat: null },
      overlayOpen,
    });
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const original = fixture.command.getMockImplementation()!;
    fixture.command.mockImplementation(async (name: string) => {
      if (name === "chat_read") await held;
      return original(name);
    });

    const opening = fixture.value.openBotChat(bot, { focusComposer: true });
    await vi.waitFor(() =>
      expect(fixture.command).toHaveBeenCalledWith("chat_read", expect.anything()),
    );
    flush(() => setOverlayOpen(true));
    flush(() => setOverlayOpen(false));
    release();
    await opening;
    flush();
    expect(fixture.value.composerFocus()).toBeNull();
  });
});

describe("own quote source reads", () => {
  it("accepts the reader's own message from the same one-to-one Chat and rejects other authors or Chats", async () => {
    const chat = {
      id: "ch1",
      owner: "u1",
      bot: "b1",
      bot_usable: true,
      status: "idle",
      active_run: null,
      plan: null,
    } as unknown as Chat;
    const bot = { id: "b1", owner: "u1", name: "Scout", chat: "ch1" } as never;
    const base = {
      chat: "ch1",
      acting: "u1",
      at: "2026-01-02T09:00:00.000Z",
      seq: "1",
      run: null,
      file: null,
    };
    const own = {
      ...base,
      id: "m-own",
      author: { kind: "user", id: "u1" },
      text: "My own line",
    } as Message;
    const foreign = {
      ...base,
      id: "m-foreign",
      author: { kind: "user", id: "u2" },
      text: "Someone else",
    } as Message;
    const otherChat = {
      ...base,
      id: "m-other-chat",
      chat: "ch2",
      author: { kind: "user", id: "u1" },
      text: "Elsewhere",
    } as Message;
    const fixture = runtime({
      state: {
        activeChat: chat,
        activeBot: bot,
        bots: [bot],
        messages: [],
      },
      messages: [own, foreign, otherChat],
    });
    await fixture.value.readQuoteSource("ch1", "m-own");
    expect(fixture.chatState.messages.map((row) => row.id)).toContain("m-own");
    expect(fixture.chatState.detachedMessageIds).toContain("m-own");

    await fixture.value.readQuoteSource("ch1", "m-foreign");
    expect(fixture.chatState.messages.map((row) => row.id)).not.toContain("m-foreign");
    await fixture.value.readQuoteSource("ch1", "m-other-chat");
    expect(fixture.chatState.messages.map((row) => row.id)).not.toContain("m-other-chat");
  });
});

describe("the runtime's restart-closed actions", () => {
  const marker = "[Service restarted — action result unknown]";

  function activeChat(): Chat {
    return {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "working",
      active_run: "r1",
      plan: null,
    } as unknown as Chat;
  }

  it("keeps the restart marker when a live action finishes unknown", async () => {
    const chat = activeChat();
    const fixture = runtime({
      state: {
        chats: [chat],
        activeChat: chat,
        runs: { h1: { active: {}, last: null } },
      },
    });
    await fixture.value.selectChat(chat);
    flush();
    fixture
      .record()
      .handleRecordEvent(event("neha.run.started", { run: "r1", chat: "h1", bot: "b1" }, "5"));
    flush();
    fixture.record().handleRecordEvent(
      event(
        "neha.action.started",
        {
          run: "r1",
          step: 1,
          action: "a1",
          tool: "shell",
          arguments: { command: "sleep 10" },
        },
        "6",
      ),
    );
    flush();
    fixture.record().handleRecordEvent(
      event(
        "neha.action.finished",
        {
          run: "r1",
          step: 1,
          action: "a1",
          tool: "shell",
          status: "unknown",
          output: "",
          truncated: false,
          omitted_bytes: 0,
          error: marker,
          image: null,
        },
        "7",
      ),
    );
    flush();
    expect(
      fixture.value.shownActivity()?.actions.find((action) => action.action === "a1"),
    ).toMatchObject({ status: "unknown", error: marker });
  });

  it("merges a restart-closed run_show snapshot over the live running action", async () => {
    const chat = activeChat();
    const options = {
      state: {
        chats: [chat],
        activeChat: chat,
        runs: { h1: { active: {}, last: null } },
      },
      runShow: undefined as RunView | undefined,
    };
    const fixture = runtime(options);
    await fixture.value.selectChat(chat);
    flush();
    fixture
      .record()
      .handleRecordEvent(event("neha.run.started", { run: "r1", chat: "h1", bot: "b1" }, "5"));
    flush();
    fixture.record().handleRecordEvent(
      event(
        "neha.action.started",
        {
          run: "r1",
          step: 1,
          action: "a1",
          tool: "shell",
          arguments: { command: "sleep 10" },
        },
        "6",
      ),
    );
    flush();
    expect(
      fixture.value.shownActivity()?.actions.find((action) => action.action === "a1")?.status,
    ).toBe("running");

    options.runShow = {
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
          status: "unknown",
          arguments: { command: "sleep 10" },
          output: "",
          truncated: false,
          omitted_bytes: 0,
          error: marker,
          image: null,
        },
      ],
      plan: [],
    } as unknown as RunView;
    await fixture.value.refreshConversation();
    await vi.waitFor(() =>
      expect(
        fixture.value.shownActivity()?.actions.find((action) => action.action === "a1")?.status,
      ).toBe("unknown"),
    );
    expect(
      fixture.value.shownActivity()?.actions.find((action) => action.action === "a1")?.error,
    ).toBe(marker);
  });
});
