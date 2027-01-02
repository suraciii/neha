import { createRoot, createSignal, createStore, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Approval,
  AttentionItem,
  AttentionListResult,
  Bot,
  Chat,
  Commands,
  Computer,
  Group,
  GroupApproval,
  NotificationList,
  QuestionView,
  RecordEvent,
  SubscriptionHandlers,
  VaultRequest,
} from "@/shared/api";
import { CURSOR_KEY } from "@/shared/lib/browser";
import { createChatRuntime } from "./runtime";
import { emptyChatState } from "./store";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const chat = {
  id: "c1",
  bot: "b1",
  bot_usable: false,
  status: "idle",
  active_run: null,
} as Chat;
const approval = {
  approval: "a1",
  seq: "4",
  chat: "c1",
  run: "r1",
  bot: "b1",
  acting: "u1",
  tool: "shell",
  summary: "run pwd",
  reason: "rule",
} as Approval;
const group = {
  id: "g1",
  owner: "u1",
  name: "Work",
  created: "2026-01-01T00:00:00.000Z",
  members: [],
  status: "waiting",
  active_runs: [{ run: "gr1", bot: "b2", status: "waiting" }],
} as Group;
const question = {
  question: "q1",
  message: "m1",
  run: "r1",
  chat: "c1",
  bot: "b1",
  acting: "u1",
  step: 1,
  index: 0,
  call: "call-0",
  input: { text: "Which environment?" },
  decision: null,
  answer: null,
  expired: false,
  closed: false,
  expires_at: null,
  seq: "3",
} as QuestionView;

const disposers: (() => void)[] = [];

beforeEach(() => {
  vi.useFakeTimers();
  localStorage.removeItem(CURSOR_KEY);
});

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.useRealTimers();
  vi.restoreAllMocks();
  localStorage.removeItem(CURSOR_KEY);
});

// Advances pending microtasks and debounce timers deterministically without
// waiting on real wall-clock polling intervals.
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
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "bot", id: "b1" },
    data,
  } as unknown as RecordEvent;
}

function summonDismissedEvent(
  seq: string,
  summon = "s-other",
  chat: string | null = "c1",
): RecordEvent {
  return event(
    "neha.summon.dismissed",
    { user: "u1", summon, ...(chat === null ? {} : { chat }) },
    seq,
  );
}

function questionItemForTest(id: string, text: string, conversation: "c1" | "g1"): AttentionItem {
  const base = chatQuestionItemFor(id, `r-${id}`, `m-${id}`);
  const kind = conversation === "g1" ? "group" : "chat";
  const bot = conversation === "g1" ? "b2" : "b1";
  return {
    ...base,
    conversation,
    conversation_kind: kind,
    bot,
    summary: text,
    question: {
      ...(base.question as Record<string, unknown>),
      chat: conversation,
      bot,
      input: { text },
    },
  } as AttentionItem;
}

function legacyQuestionForTest(id: string, text: string): AttentionItem {
  const { conversation_kind: _kind, ...rest } = questionItemForTest(id, text, "c1");
  return rest as AttentionItem;
}

/// Builds one runtime over a fake command surface.
function runtimeWith(
  command: ReturnType<typeof vi.fn>,
  options: {
    view?: () => "chats" | "board";
    activeBoardId?: () => string | null;
    isBoardConversation?: (id: string) => boolean;
    setBoardContentEvents?: ReturnType<typeof vi.fn>;
  } = {},
) {
  let handlers = {} as SubscriptionHandlers;
  const connectionListeners = new Set<(connected: boolean) => void>();
  const commands = {
    command,
    subscribe: vi.fn(async (value: SubscriptionHandlers) => {
      handlers = value;
    }),
    supportsAutomations: () => true,
    addConnectionListener: vi.fn((listener: (connected: boolean) => void) => {
      connectionListeners.add(listener);
      return () => {
        connectionListeners.delete(listener);
      };
    }),
  } as unknown as Commands;
  const [chatState, setChatState] = createStore(emptyChatState());
  const setBoardContentEvents = options.setBoardContentEvents ?? vi.fn();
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
      setBoardContentEvents: setBoardContentEvents as unknown as (
        value: number | ((prev: number) => number),
      ) => number,
      isBoardConversation: options.isBoardConversation ?? (() => false),
      activeBoardId: options.activeBoardId,
      setView: vi.fn(),
      settingsOpen: () => false,
      searchOpen: () => false,
      updateChat: (patch: Partial<typeof chatState>) =>
        setChatState((draft) => {
          Object.assign(draft, patch);
        }),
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
    chatState,
    setChatState,
    handlers: () => handlers,
    setBoardContentEvents,
    connection: (connected: boolean) => {
      for (const listener of [...connectionListeners]) listener(connected);
    },
  };
}

/// The commands every runtime start reads before calibration.
function baseCommands(name: string) {
  if (name === "notification_list") return { mutes: [] };
  if (name === "presence_report") return {};
  return undefined;
}

describe("calibration", () => {
  it("does not restore the old account's approvals after the session ends", async () => {
    let resolveAttention!: (value: AttentionListResult) => void;
    let attentionAsked!: () => void;
    const asked = new Promise<void>((resolve) => {
      attentionAsked = resolve;
    });
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        attentionAsked();
        return new Promise<AttentionListResult>((resolve) => {
          resolveAttention = resolve;
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, setChatState, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await asked;
    // The User signs out while the attention read is still in flight: the
    // runtime resets and the stores clear. The answer about the old session
    // must not put its approvals back.
    value.resetSession();
    setChatState(() => emptyChatState());
    resolveAttention({
      items: [
        {
          kind: "approval",
          conversation: "c1",
          conversation_kind: "chat",
          bot: "b1",
          run: "r1",
          id: "a1",
          created_at: "2026-01-01T00:00:00.000Z",
          waiting_on: "u1",
          summary: "run pwd",
          approval: approval,
        },
      ],
    });
    await settle(() => {
      expect(command).toHaveBeenCalledWith(
        "attention_list",
        undefined,
        undefined,
        undefined,
        expect.objectContaining({ certainOnFrameError: true }),
      );
    });
    // Yield past every microtask the deferred read's answer releases.
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(chatState.pending).toEqual({});
    expect(chatState.approvals).toEqual([]);
    expect(value.focus()).toBeNull();
    // The page still owns the event route after the reset.
    value.handleRecordEvent(event("neha.notification.muted", {}));
  });

  it("hydrates an open Question and a Group Approval before any Conversation is read", async () => {
    let asked!: () => void;
    const reading = new Promise<void>((resolve) => {
      asked = resolve;
    });
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        asked();
        return {
          items: [
            {
              kind: "question",
              conversation: "c1",
              conversation_kind: "chat",
              bot: "b1",
              run: "r1",
              id: "q1",
              created_at: "2026-01-01T00:00:00.000Z",
              waiting_on: "u1",
              summary: "Which environment?",
              question,
            },
            {
              kind: "approval",
              conversation: "g1",
              conversation_kind: "group",
              bot: "b2",
              run: "gr1",
              id: "a2",
              created_at: "2026-01-01T00:00:01.000Z",
              waiting_on: "u1",
              summary: "run pwd",
              approval: { ...approval, approval: "a2", chat: "g1", run: "gr1", bot: "b2" },
            },
          ],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await reading;
    await settle(() => {
      expect(value.attentionEntries().map((entry) => entry.kind)).toEqual(["approval", "question"]);
    });
    // No Conversation was read: both entries come from the one list, and the
    // waiting-Bot count names both Bots.
    expect(value.waitingBots()).toBe(2);
    expect(value.attentionEntries().map((entry) => entry.bot)).toEqual(["b2", "b1"]);
  });
  it("keeps a muted Group's wait out of digest previews when the Group list read fails", async () => {
    let groupReadFails = true;
    const mutedGroupQuestion = {
      kind: "question",
      conversation: "g1",
      conversation_kind: "group",
      bot: "b2",
      run: "r-g1",
      id: "q1",
      created_at: "2026-01-01T00:00:01.000Z",
      waiting_on: "u1",
      summary: "Muted question",
      question: {
        ...question,
        question: "q1",
        message: "m-g1",
        run: "r-g1",
        chat: "g1",
        bot: "b2",
        input: { text: "Muted question" },
      },
    } as AttentionItem;
    const liveChatQuestion = {
      ...chatQuestionItemFor("q2", "r2", "m2"),
      summary: "Live question",
      question: {
        ...chatQuestionItemFor("q2", "r2", "m2").question!,
        input: { text: "Live question" },
      },
    } as AttentionItem;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        return { mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") {
        if (groupReadFails) throw new Error("group_list unavailable");
        return [group];
      }
      if (name === "attention_list") {
        return {
          items: [mutedGroupQuestion, liveChatQuestion],
          waiting_requests: 1,
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    await value.loadMutes();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));

    // The Group list failed, but the authoritative attention item names the
    // muted Group; only the unmuted Chat question is previewed.
    expect(chatState.groups).toEqual([]);
    expect(value.digestWaiting()).toBe(1);
    expect(value.digestWaitingPreviews()).toEqual(["Live question"]);

    // The recovered Group list gives the same body text and accessible count.
    groupReadFails = false;
    await value.recordHooks.calibrate();
    await settle(() => expect(chatState.groups.map((known) => known.id)).toEqual(["g1"]));
    expect(value.digestWaiting()).toBe(1);
    expect(value.digestWaitingPreviews()).toEqual(["Live question"]);
  });
  it("withholds digest previews until a delayed mute table read succeeds", async () => {
    let release!: (list: NotificationList) => void;
    const list: NotificationList = {
      mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }],
    };
    const mutedQuestion = {
      kind: "question",
      conversation: "g1",
      conversation_kind: "group",
      bot: "b2",
      run: "r-g1",
      id: "q1",
      created_at: "2026-01-01T00:00:01.000Z",
      waiting_on: "u1",
      summary: "Muted question",
      question: {
        ...question,
        question: "q1",
        message: "m-g1",
        run: "r-g1",
        chat: "g1",
        bot: "b2",
        input: { text: "Muted question" },
      },
    } as AttentionItem;
    const liveBase = chatQuestionItemFor("q2", "r2", "m2");
    const liveQuestion = {
      ...liveBase,
      summary: "Live question",
      question: {
        ...(liveBase.question ?? question),
        input: { text: "Live question" },
      },
    } as AttentionItem;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        return new Promise<NotificationList>((resolve) => {
          release = resolve;
        });
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return {
          items: [mutedQuestion, liveQuestion],
          waiting_requests: 1,
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const started = value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    // The authoritative count is available before the mute table; previews
    // stay empty because neither scope is confirmed unmuted yet.
    expect(value.digestWaiting()).toBe(1);
    expect(value.digestWaitingPreviews()).toEqual([]);

    release(list);
    await started;
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));
    expect(value.digestWaiting()).toBe(1);
  });
  it("withholds digest previews when the mute read fails and restores on retry", async () => {
    let fail = true;
    const mutedQuestion = {
      kind: "question",
      conversation: "g1",
      conversation_kind: "group",
      bot: "b2",
      run: "r-g1",
      id: "q1",
      created_at: "2026-01-01T00:00:01.000Z",
      waiting_on: "u1",
      summary: "Muted question",
      question: {
        ...question,
        question: "q1",
        message: "m-g1",
        run: "r-g1",
        chat: "g1",
        bot: "b2",
        input: { text: "Muted question" },
      },
    } as AttentionItem;
    const liveBase = chatQuestionItemFor("q2", "r2", "m2");
    const liveQuestion = {
      ...liveBase,
      summary: "Live question",
      question: {
        ...(liveBase.question ?? question),
        input: { text: "Live question" },
      },
    } as AttentionItem;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        if (fail) throw new Error("notification_list unavailable");
        return { mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return {
          items: [mutedQuestion, liveQuestion],
          waiting_requests: 1,
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(value.digestWaiting()).toBe(1);
    expect(value.digestWaitingPreviews()).toEqual([]);

    // A reconnect-style retry confirms the table and reveals only the live
    // Chat question.
    fail = false;
    await value.loadMutes();
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));
    expect(value.digestWaiting()).toBe(1);
  });
  it("re-reads attention when another member's Group Question arrives", async () => {
    let include = false;
    let seen = 0;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        seen += 1;
        return {
          items: include ? [groupQuestionItem()] : [],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(seen).toBe(1));
    // The owner asks the Bot a Question in the Group. A Post member receives
    // the request, shows the Card, and asks the Space whether they may answer.
    include = true;
    value.handleRecordEvent(
      event(
        "neha.question.requested",
        {
          question: "q9",
          message: "m9",
          run: "r9",
          chat: "g1",
          bot: "b2",
          acting: "u2",
          step: 1,
          index: 0,
          call: "call-0",
          input: { text: "Which channel?" },
          expires_at: null,
        },
        "9",
      ),
    );
    await settle(() => {
      const entry = value.attentionEntries().find((known) => known.kind === "question");
      expect(entry?.question.question).toBe("q9");
      expect(chatState.attention.questions.q9).toBe("g1");
    });
    expect(seen).toBeGreaterThanOrEqual(2);
  });

  it("keeps a read-only member's Group Question out of attention", async () => {
    const include = false;
    let seen = 0;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        seen += 1;
        return {
          items: include ? [groupQuestionItem()] : [],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(seen).toBe(1));
    // The Space's answer is empty: a Read-only member may not answer.
    value.handleRecordEvent(
      event(
        "neha.question.requested",
        {
          question: "q9",
          message: "m9",
          run: "r9",
          chat: "g1",
          bot: "b2",
          acting: "u2",
          step: 1,
          index: 0,
          call: "call-0",
          input: { text: "Which channel?" },
          expires_at: null,
        },
        "9",
      ),
    );
    await settle(() => expect(seen).toBeGreaterThanOrEqual(2));
    expect(chatState.attention.questions.q9).toBeUndefined();
    expect(value.attentionEntries().some((entry) => entry.kind === "question")).toBe(false);
  });

  it("retires Questions, credential requests, and takeover waits the Space no longer lists", async () => {
    let listed = true;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return {
          items: listed
            ? [groupQuestionItem(), groupCredentialItem(), groupControlRequestItem()]
            : [],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.attentionEntries()).toHaveLength(3));
    expect(chatState.questions.q9).toBeDefined();
    expect(chatState.requests.v9).toBeDefined();
    expect(chatState.waits.r9).toBeDefined();

    // A later authoritative read names none of them: an answer, a decline, or
    // a withdrawn request elsewhere settles them without a local guess.
    listed = false;
    handlers().onSnapshot?.([], "5", false);
    await settle(() => expect(value.attentionEntries()).toHaveLength(0));
    expect(chatState.questions.q9).toBeUndefined();
    expect(chatState.requests.v9).toBeUndefined();
    expect(chatState.waits.r9).toBeUndefined();
  });

  it("forgets a removed Group's attention projections", async () => {
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return groupsPresent ? [group] : [];
      if (name === "attention_list") {
        return {
          items: groupsPresent
            ? [groupQuestionItem(), groupCredentialItem(), groupControlRequestItem()]
            : [],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    let groupsPresent = true;
    const { value, chatState, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.attentionEntries()).toHaveLength(3));

    // The Group is removed (leave, deletion, or the last access grant): its
    // Questions, credential requests, and screen waits stop counting at once,
    // before any read.
    groupsPresent = false;
    value.handleRecordEvent(
      event("neha.group.deleted", { group: "g1", was_public: false, members: ["u1"] }, "11"),
    );
    await settle(() => expect(value.attentionEntries()).toHaveLength(0));
    expect(chatState.questions.q9).toBeUndefined();
    expect(chatState.requests.v9).toBeUndefined();
    expect(chatState.waits.r9).toBeUndefined();
  });
  it("does not resurrect a takeover the User answers while calibration reads", async () => {
    let calls = 0;
    let asked!: () => void;
    const waiting = new Promise<void>((resolve) => {
      asked = resolve;
    });
    let release!: (value: AttentionListResult) => void;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        calls += 1;
        if (calls === 1)
          return { items: [groupControlRequestItem()] } satisfies AttentionListResult;
        asked();
        return new Promise<AttentionListResult>((resolve) => {
          release = resolve;
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(calls).toBe(1));
    expect(value.attentionEntries()).toHaveLength(1);
    expect(chatState.attention.takeovers.r9).toBe("g1");

    // A coalesced calibration starts and its answer waits.
    handlers().onSnapshot?.([], "3", false);
    await waiting;
    // The User answers the takeover while that read is in flight.
    handlers().onEvent?.(event("neha.run.resumed", { run: "r9" }, "4"));
    // The stale answer names the withdrawn wait; the feed replays the answer
    // over it, so the old snapshot cannot bring the Card back.
    release({ items: [groupControlRequestItem()] });
    await settle(() => expect(value.attentionEntries()).toHaveLength(0));
    expect(chatState.waits.r9).toBeUndefined();
  });

  it("does not restore a deleted Group's waits from an in-flight calibration", async () => {
    let calls = 0;
    let asked!: () => void;
    const waiting = new Promise<void>((resolve) => {
      asked = resolve;
    });
    let release!: (value: AttentionListResult) => void;
    const items = [groupQuestionItem(), groupCredentialItem(), groupControlRequestItem()];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        calls += 1;
        if (calls === 1) return { items } satisfies AttentionListResult;
        asked();
        return new Promise<AttentionListResult>((resolve) => {
          release = resolve;
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.attentionEntries()).toHaveLength(3));

    handlers().onSnapshot?.([], "3", false);
    await waiting;
    // The Group is removed while the read is in flight.
    handlers().onEvent?.(
      event("neha.group.deleted", { group: "g1", was_public: false, members: ["u1"] }, "4"),
    );
    release({ items });
    await settle(() => expect(value.attentionEntries()).toHaveLength(0));
    expect(chatState.questions.q9).toBeUndefined();
    expect(chatState.requests.v9).toBeUndefined();
    expect(chatState.waits.r9).toBeUndefined();
  });

  it("drops a queued attention calibration when the session ends", async () => {
    let calls = 0;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        calls += 1;
        return { items: [] } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(calls).toBe(1));

    // An authority change queues a debounced read, and the User signs out
    // before it fires: the reset clears the timer, so no command follows.
    handlers().onEvent?.(
      event("neha.group.grant_revoked", { group: "g1", principal: { kind: "bot", id: "b2" } }, "3"),
    );
    value.resetSession();
    await vi.advanceTimersByTimeAsync(300);
    expect(calls).toBe(1);
  });

  it("zeroes the waiting count when a Bot's access is revoked", async () => {
    let revoked = false;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        return { items: revoked ? [] : [chatQuestionItem()] } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(1));

    revoked = true;
    handlers().onEvent?.(
      event("neha.bot.access.changed", { bot: "b1", access: { kind: "owner_only" } }, "4"),
    );
    await settle(() => expect(value.waitingBots()).toBe(0));
    expect(value.attentionEntries()).toHaveLength(0);
  });

  it("keeps a calibrated Question counting while its Chat opens", async () => {
    let items = [chatQuestionItem()];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") return { items } satisfies AttentionListResult;
      if (name === "chat_read") return { messages: [], has_more: false };
      if (name === "file_list") return [];
      if (name === "approval_list") return [];
      // A plain conversation read: no attention identity rides on this row.
      if (name === "question_list") return [question];
      throw new Error(`unexpected command ${name}`);
    });
    const { value, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(1));

    await value.selectChat(chat);
    expect(value.waitingBots()).toBe(1);

    // A new request that lands while the Chat is open still counts.
    items = [chatQuestionItem(), chatQuestionItemFor("q2", "r2", "m2")];
    handlers().onEvent?.(
      event(
        "neha.question.requested",
        {
          question: "q2",
          message: "m2",
          run: "r2",
          chat: "c1",
          bot: "b1",
          acting: "u1",
          step: 1,
          index: 0,
          call: "call-0",
          input: { text: "Which environment?" },
          expires_at: null,
        },
        "8",
      ),
    );
    await settle(() =>
      expect(value.attentionEntries().filter((entry) => entry.kind === "question")).toHaveLength(2),
    );

    // Answering q1 takes the authoritative identity with the projection.
    handlers().onEvent?.(
      event(
        "neha.question.decided",
        { question: "q1", run: "r1", decision: { kind: "answered", text: "Dev" } },
        "9",
      ),
    );
    await settle(() =>
      expect(value.attentionEntries().filter((entry) => entry.kind === "question")).toHaveLength(1),
    );
    handlers().onEvent?.(
      event(
        "neha.question.decided",
        { question: "q2", run: "r2", decision: { kind: "answered", text: "Dev" } },
        "10",
      ),
    );
    await settle(() => expect(value.waitingBots()).toBe(0));
  });

  it("keeps a calibrated takeover counting while its Chat opens", async () => {
    const waitingChat = {
      ...chat,
      bot_usable: true,
      active_run: "r9",
      status: "waiting",
      waiting: { reason: "control_request", text: "Sign in", answer: null, request: "t9" },
    };
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list")
        return { items: [chatTakeoverItem()] } satisfies AttentionListResult;
      if (name === "chat_read") return { messages: [], has_more: false };
      if (name === "file_list") return [];
      if (name === "approval_list") return [];
      if (name === "question_list") return [];
      if (name === "bot_show") return { bot: bot, computer: computer, chat: waitingChat };
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(1));

    await value.selectChat(chat);
    // The Bot's own read replaced the wait with the same takeover, unmarked:
    // the authoritative identity still counts it.
    expect(chatState.waits.r9?.reason).toBe("control_request");
    expect(value.waitingBots()).toBe(1);

    handlers().onEvent?.(event("neha.run.resumed", { run: "r9" }, "9"));
    await settle(() => expect(value.waitingBots()).toBe(0));
  });

  it("counts the acting User's Question after its two live frames", async () => {
    let answerable = false;
    let attentionCalls = 0;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        attentionCalls += 1;
        return { items: answerable ? [chatQuestionItem()] : [] } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(attentionCalls).toBe(1));
    expect(value.waitingBots()).toBe(0);

    // The journal writes the Message before the request. The placeholder row
    // has no identity; the request frame supplies the acting User's id and the
    // debounced read confirms it.
    answerable = true;
    handlers().onEvent?.(
      event(
        "neha.message.added",
        {
          message: "m1",
          chat: "c1",
          text: "",
          run: "r1",
          step: 1,
          index: 0,
          call: "call-0",
          card: { kind: "question", question: "q1", input: { text: "Which environment?" } },
        },
        "2",
      ),
    );
    handlers().onEvent?.(
      event(
        "neha.question.requested",
        {
          question: "q1",
          message: "m1",
          run: "r1",
          chat: "c1",
          bot: "b1",
          acting: "u1",
          step: 1,
          index: 0,
          call: "call-0",
          input: { text: "Which environment?" },
          expires_at: null,
        },
        "3",
      ),
    );
    await settle(() => expect(value.waitingBots()).toBe(1));

    // A role downgrade makes the Space stop naming it: the next authoritative
    // read takes the identity away.
    answerable = false;
    handlers().onEvent?.(
      event(
        "neha.group.grant_set",
        { group: "g1", principal: { kind: "user", id: "u1" }, role: "read" },
        "4",
      ),
    );
    await settle(() => expect(value.waitingBots()).toBe(0));
  });

  it("keeps another Group's bounded Approval while an unrelated Chat opens", async () => {
    const other = { ...chat, id: "c2", bot: "b2", bot_usable: false } as Chat;
    let listed = true;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat, other];
      if (name === "group_list") return [group];
      if (name === "attention_list")
        return {
          items: listed ? [boundedGroupApprovalItem()] : [],
        } satisfies AttentionListResult;
      if (name === "chat_read") return { messages: [], has_more: false };
      if (name === "file_list") return [];
      if (name === "approval_list") return [];
      if (name === "question_list") return [];
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(1));
    expect(chatState.groupApprovals.g1).toBeTruthy();

    // Opening a Chat that is not the Group keeps the other Group's Card.
    await value.selectChat(other);
    expect(value.waitingBots()).toBe(1);

    // The Group's deletion is the authority that clears it.
    listed = false;
    handlers().onEvent?.(
      event("neha.group.deleted", { group: "g1", was_public: false, members: ["u1"] }, "9"),
    );
    await settle(() => expect(value.waitingBots()).toBe(0));
    expect(chatState.groupApprovals.g1).toBeUndefined();
  });

  it("keeps a bounded Group Approval when the Group list read fails", async () => {
    let failGroups = false;
    let attentionCalls = 0;
    let items = [boundedGroupApprovalItem()];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") {
        if (failGroups) throw new Error("group list unavailable");
        return [group];
      }
      if (name === "attention_list") {
        attentionCalls += 1;
        return { items } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, setChatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(1));
    expect(chatState.groupApprovals.g1).toBeTruthy();

    // A failed Group read is not the Space saying the User left: it must not
    // empty the Card, and the attention answer rebuilds one the page lost.
    setChatState((draft) => {
      delete draft.groupApprovals.g1;
    });
    failGroups = true;
    handlers().onSnapshot?.([], "3", false);
    await settle(() => expect(attentionCalls).toBe(2));
    expect(value.waitingBots()).toBe(1);
    expect(chatState.attention.approvals.a4).toBe("g1");
    expect(chatState.groupApprovals.g1?.some((card) => card.approval === "a4")).toBe(true);

    // Only the authoritative list no longer naming it removes the Card.
    failGroups = false;
    items = [];
    handlers().onSnapshot?.([], "5", false);
    await settle(() => expect(value.waitingBots()).toBe(0));
    expect(chatState.groupApprovals.g1).toBeUndefined();
  });

  it("prunes a Group lost while offline even when the new list never names it", async () => {
    let gone = false;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return gone ? [] : [group];
      if (name === "attention_list")
        return {
          items: gone ? [] : [boundedGroupApprovalItem()],
        } satisfies AttentionListResult;
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(1));
    expect(chatState.groupApprovals.g1).toBeTruthy();

    // The reconnect snapshot reads a Group list that no longer names g1 and an
    // attention list with no item in it. Calibration prunes by identity, not
    // by iterating only the Groups that survived.
    gone = true;
    handlers().onSnapshot?.([], "3", false);
    await settle(() => expect(value.waitingBots()).toBe(0));
    expect(chatState.groupApprovals.g1).toBeUndefined();
    expect(chatState.attention.approvals.a4).toBeUndefined();
  });
  it("keeps the Runs the lists named when attention_list fails", async () => {
    const workingChat = { ...chat, active_run: "r1", status: "working" } as Chat;
    const workingGroup = {
      ...group,
      active_runs: [{ run: "gr1", bot: "b2", status: "waiting" }],
    } as Group;
    let legacyApprovals = 0;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [workingChat];
      if (name === "group_list") return [workingGroup];
      if (name === "attention_list") throw new Error("network unavailable");
      if (name === "approval_list") {
        legacyApprovals += 1;
        return [];
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);

    await settle(() => expect(chatState.runs.c1?.active.r1).toBe("running"));
    expect(chatState.runs.g1?.active.gr1).toBe("waiting");
    expect(legacyApprovals).toBe(0);
    expect(value.waitingBots()).toBe(0);
  });

  it("falls back to approvals and the Vault on a Space without attention_list", async () => {
    let legacyReads = 0;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") throw new Error("the frame is not valid JSON");
      if (name === "approval_list") {
        legacyReads += 1;
        return [{ ...approval, seq: "1" }];
      }
      if (name === "vault_list") {
        legacyReads += 1;
        return { entries: [], requests: [] };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);

    await settle(() => expect(chatState.pending.a1).toBeTruthy());
    expect(chatState.attention.approvals.a1).toBe("c1");
    expect(value.waitingBots()).toBe(1);
    expect(legacyReads).toBe(2);
  });

  it("reconciles a Group Run's bounded Approval when the Run ends", async () => {
    let items = [boundedGroupApprovalItem()];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") return { items } satisfies AttentionListResult;
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(1));

    items = [];
    handlers().onEvent?.(
      event(
        "neha.run.finished",
        { run: "gr1", status: "succeeded", reply: null, usage: null },
        "9",
      ),
    );
    await settle(() => expect(value.waitingBots()).toBe(0));
    expect(chatState.groupApprovals.g1).toBeUndefined();
    expect(chatState.attention.approvals.a4).toBeUndefined();
  });

  it("clears a Subagent's wait when its Run ends", async () => {
    const subagentChat = { ...chat, bot: "b1" } as Chat;
    let items = [
      {
        kind: "approval",
        conversation: "c1",
        conversation_kind: "chat",
        bot: "b1",
        run: "sub1",
        id: "a-sub",
        created_at: "2026-01-01T00:00:00.000Z",
        waiting_on: "u1",
        summary: "printf hi",
        approval: {
          ...approval,
          approval: "a-sub",
          run: "sub1",
          chat: "c1",
          bot: "b1",
          acting: "u1",
        },
      },
    ] satisfies AttentionItem[];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [subagentChat];
      if (name === "group_list") return [];
      if (name === "attention_list") return { items } satisfies AttentionListResult;
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    handlers().onEvent?.(
      event(
        "neha.run.queued",
        {
          run: "sub1",
          chat: "c1",
          bot: "b1",
          subagent: "s1",
          subagent_title: "Research",
        },
        "2",
      ),
    );
    await settle(() => expect(value.waitingBots()).toBe(1));

    items = [];
    handlers().onEvent?.(
      event(
        "neha.run.finished",
        { run: "sub1", status: "succeeded", reply: null, usage: null },
        "9",
      ),
    );
    await settle(() => expect(value.waitingBots()).toBe(0));
    expect(chatState.pending["a-sub"]).toBeUndefined();
    expect(chatState.attention.approvals["a-sub"]).toBeUndefined();
  });

  it("reconciles a Group bounded Approval when a Subagent Run ends", async () => {
    let items = [{ ...boundedGroupApprovalItem(), run: "sub-gr", id: "a-sub" }] as AttentionItem[];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") return { items } satisfies AttentionListResult;
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(1));

    // A Group Subagent asks with a bounded Card; its end names a child Run, so
    // only the authoritative read can retire the Card it leaves behind.
    handlers().onEvent?.(
      event(
        "neha.run.queued",
        {
          run: "sub-gr",
          chat: "g1",
          bot: "b2",
          subagent: "s1",
          subagent_title: "Research",
        },
        "2",
      ),
    );
    items = [];
    handlers().onEvent?.(
      event(
        "neha.run.finished",
        { run: "sub-gr", status: "succeeded", reply: null, usage: null },
        "9",
      ),
    );
    await settle(() => expect(value.waitingBots()).toBe(0));
    expect(chatState.groupApprovals.g1).toBeUndefined();
  });

  it("keeps a credential request and a takeover a concurrent read added", async () => {
    let calls = 0;
    let asked!: () => void;
    const waiting = new Promise<void>((resolve) => {
      asked = resolve;
    });
    let release!: (value: AttentionListResult) => void;
    const takeoverAnswer: unknown = {
      waiting: { reason: "control_request", text: "Sign in", answer: null, request: "t9" },
    };
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        calls += 1;
        if (calls === 1) return { items: [] } satisfies AttentionListResult;
        asked();
        return new Promise<AttentionListResult>((resolve) => {
          release = resolve;
        });
      }
      if (name === "vault_list") {
        return {
          entries: [],
          requests: [
            {
              request: "v-new",
              run: "rv",
              chat: "c1",
              bot: "b2",
              kind: "secret",
              name: "token",
              label: "Deploy key",
              purpose: "Deploy",
              saved: false,
              declined: false,
            },
          ],
        };
      }
      if (name === "control_decide") return takeoverAnswer;
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, setChatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(calls).toBe(1));

    // Placement only; r9 has no wait or identity before this read starts.
    handlers().onEvent?.(event("neha.run.queued", { run: "r9", chat: "c1", bot: "b1" }, "2"));
    expect(chatState.waits.r9).toBeUndefined();
    expect(chatState.attention.takeovers.r9).toBeUndefined();
    handlers().onSnapshot?.([], "3", false);
    await waiting;

    // Both writes land directly in the store while the old answer is in
    // flight: a whole-Vault read and a takeover decision response, no events.
    await expect(value.refreshVault()).resolves.toBe("ready");
    expect(chatState.requests["v-new"]).toBeTruthy();
    // A Vault read alone cannot prove answerability; calibration owns the id.
    expect(chatState.attention.requests["v-new"]).toBeUndefined();

    setChatState((draft) => {
      draft.waits.r9 = { reason: "control_request", text: "Sign in", request: "t9", answer: null };
    });
    flush();
    await value.decideControlRequest("r9", false);
    // The sentinel exists only because the decision response wrote it during
    // the read: it was absent before, and the old answer below predates it.
    expect(chatState.attention.takeovers.r9).toBe("c1");
    expect(chatState.waits.r9?.reason).toBe("control_request");

    release({ items: [] });
    await settle(() => expect(value.waitingBots()).toBe(1));
    expect(chatState.waits.r9?.reason).toBe("control_request");
    expect(chatState.attention.takeovers.r9).toBe("c1");
    // The credential projection is not pruned by the older read; the next
    // authoritative attention answer decides whether it counts.
    expect(chatState.requests["v-new"]).toBeTruthy();
  });

  it("lets a withdrawal during the read retire the takeover answer", async () => {
    let calls = 0;
    const waits: Array<() => void> = [];
    const releases: Array<(value: AttentionListResult) => void> = [];
    const answers = [
      { waiting: { reason: "control_request", text: "Sign in", answer: null, request: "t9" } },
      { waiting: null },
    ];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        calls += 1;
        if (calls === 1) return { items: [] } satisfies AttentionListResult;
        return new Promise<AttentionListResult>((resolve) => {
          releases.push(resolve);
          waits.shift()?.();
        });
      }
      if (name === "control_decide") return answers.shift();
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, setChatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(calls).toBe(1));

    handlers().onEvent?.(event("neha.run.queued", { run: "r9", chat: "c1", bot: "b1" }, "2"));
    const second = new Promise<void>((resolve) => waits.push(resolve));
    handlers().onSnapshot?.([], "3", false);
    await second;

    setChatState((draft) => {
      draft.waits.r9 = { reason: "control_request", text: "Sign in", request: "t9", answer: null };
    });
    flush();
    await value.decideControlRequest("r9", false);
    expect(chatState.attention.takeovers.r9).toBe("c1");
    await value.decideControlRequest("r9", false);
    expect(chatState.waits.r9).toBeUndefined();
    expect(chatState.attention.takeovers.r9).toBeUndefined();

    // The older answer still names the withdrawn takeover and a new Question.
    // The Question is the sentinel: it exists only after the write-back, so the
    // absence of r9 below is the write-back's own result.
    releases[0]?.({
      items: [chatTakeoverItem(), chatQuestionItemFor("q2", "r2", "m2")],
    });
    await settle(() => expect(chatState.attention.questions.q2).toBe("c1"));
    expect(chatState.waits.r9).toBeUndefined();
    expect(chatState.attention.takeovers.r9).toBeUndefined();
    expect(value.waitingBots()).toBe(1);
  });

  it("establishes a takeover the next read names after an earlier withdrawal", async () => {
    let calls = 0;
    const waits: Array<() => void> = [];
    const releases: Array<(value: AttentionListResult) => void> = [];
    const answers = [
      { waiting: { reason: "control_request", text: "Sign in", answer: null, request: "t9" } },
      { waiting: null },
    ];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        calls += 1;
        if (calls === 1) return { items: [] } satisfies AttentionListResult;
        return new Promise<AttentionListResult>((resolve) => {
          releases.push(resolve);
          waits.shift()?.();
        });
      }
      if (name === "control_decide") return answers.shift();
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, setChatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(calls).toBe(1));
    handlers().onEvent?.(event("neha.run.queued", { run: "r9", chat: "c1", bot: "b1" }, "2"));

    // Read 2: confirm and withdraw r9 while the answer is in flight.
    const second = new Promise<void>((resolve) => waits.push(resolve));
    handlers().onSnapshot?.([], "3", false);
    await second;
    setChatState((draft) => {
      draft.waits.r9 = { reason: "control_request", text: "Sign in", request: "t9", answer: null };
    });
    flush();
    await value.decideControlRequest("r9", false);
    await value.decideControlRequest("r9", false);
    releases[0]?.({ items: [chatQuestionItemFor("q2", "r2", "m2")] });
    await settle(() => expect(chatState.attention.questions.q2).toBe("c1"));
    expect(chatState.attention.takeovers.r9).toBeUndefined();

    // Read 3: nothing changes during it, and the Space names a new request for
    // the same Run. That answer must establish the identity again.
    const third = new Promise<void>((resolve) => waits.push(resolve));
    handlers().onSnapshot?.([], "5", false);
    await third;
    releases[1]?.({
      items: [
        {
          ...chatTakeoverItem(),
          id: "t10",
          wait: { reason: "control_request", text: "Sign in again", answer: null, request: "t10" },
        },
        chatQuestionItemFor("q1", "r1", "m1"),
      ],
    });
    await settle(() => expect(chatState.attention.questions.q1).toBe("c1"));
    expect(chatState.attention.takeovers.r9).toBe("c1");
    expect(chatState.waits.r9?.request).toBe("t10");
    expect(value.waitingBots()).toBe(1);
  });

  it("does not recount a revoked credential request from a Vault refresh", async () => {
    let listed = true;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list")
        return {
          items: listed ? [groupCredentialItem()] : [],
        } satisfies AttentionListResult;
      if (name === "vault_list") {
        // The Space's Vault read still names the pending request; it does not
        // carry the permission the attention projection checks.
        return {
          entries: [],
          requests: [
            {
              request: "v9",
              run: "r9",
              chat: "g1",
              bot: "b2",
              kind: "secret",
              name: "deploy",
              label: "Deploy key",
              purpose: "Push the release",
              saved: false,
              declined: false,
            },
          ],
        };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(1));
    expect(chatState.attention.requests.v9).toBe("g1");

    // The Space no longer names it: the access that made it answerable was
    // withdrawn, so the identity and the projection go.
    listed = false;
    handlers().onSnapshot?.([], "3", false);
    await settle(() => expect(value.waitingBots()).toBe(0));
    expect(chatState.attention.requests.v9).toBeUndefined();

    // A later whole-Vault read is not an answerability read: it may restore
    // the projection, but the title and Roster keep it out.
    await expect(value.refreshVault()).resolves.toBe("ready");
    expect(chatState.requests.v9).toBeTruthy();
    expect(chatState.attention.requests.v9).toBeUndefined();
    expect(value.waitingBots()).toBe(0);
  });

  it("counts a Group takeover when the Group list read fails", async () => {
    let failGroups = false;
    let items: AttentionItem[] = [];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") {
        if (failGroups) throw new Error("group list unavailable");
        return [group];
      }
      if (name === "attention_list") return { items } satisfies AttentionListResult;
      throw new Error(`unexpected command ${name}`);
    });
    const { value, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(value.waitingBots()).toBe(0));

    // The Group was read before; a later refresh fails while the Space's
    // attention answer still names a takeover in it. The row must keep the
    // Group and the Bot the answer names.
    failGroups = true;
    items = [groupControlRequestItem()];
    handlers().onSnapshot?.([], "3", false);
    await settle(() => expect(value.waitingBots()).toBe(1));
    const entry = value.attentionEntries().find((known) => known.kind === "control_request");
    expect(entry?.bot).toBe("b2");
    expect(entry?.conversation?.id).toBe("g1");
  });
  it("keeps the failed legacy class while its sibling read updates", async () => {
    let approvalFails = false;
    let vaultFails = false;
    let approvals: GroupApproval[] = [{ ...approval, seq: "1" }];
    let requests: VaultRequest[] = [
      {
        request: "v1",
        run: "r1",
        chat: "c1",
        bot: "b3",
        kind: "secret",
        name: "token",
        label: "Deploy key",
        purpose: "Deploy",
        saved: false,
        declined: false,
      },
    ];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") throw new Error("the frame is not valid JSON");
      if (name === "approval_list") {
        if (approvalFails) throw new Error("approval read failed");
        return approvals;
      }
      if (name === "vault_list") {
        if (vaultFails) throw new Error("vault read failed");
        return { entries: [], requests };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.pending.a1).toBeTruthy());
    await settle(() => expect(chatState.requests.v1).toBeTruthy());
    expect(value.waitingBots()).toBe(2);

    // The approval answer updates while the Vault read fails: the old request
    // and its identity stay.
    approvalFails = false;
    vaultFails = true;
    approvals = [{ ...approval, seq: "2", summary: "the newer approval" }];
    handlers().onSnapshot?.([], "3", false);
    await settle(() => expect(chatState.pending.a1?.summary).toBe("the newer approval"));
    expect(chatState.requests.v1).toBeTruthy();
    expect(chatState.attention.requests.v1).toBe("c1");
    expect(value.waitingBots()).toBe(2);

    // The reverse: the approval read fails, so its old card and identity stay,
    // while the Vault answer retires the old request and lists the new one.
    approvalFails = true;
    vaultFails = false;
    requests = [
      {
        request: "v2",
        run: "r2",
        chat: "c2",
        bot: "b4",
        kind: "secret",
        name: "deploy",
        label: "Deploy token",
        purpose: "Deploy",
        saved: false,
        declined: false,
      },
    ];
    handlers().onSnapshot?.([], "5", false);
    await settle(() => expect(chatState.requests.v2).toBeTruthy());
    expect(chatState.pending.a1?.summary).toBe("the newer approval");
    expect(chatState.attention.approvals.a1).toBe("c1");
    expect(chatState.requests.v1).toBeUndefined();
    expect(chatState.attention.requests.v1).toBeUndefined();
    expect(chatState.attention.requests.v2).toBe("c2");
    expect(value.waitingBots()).toBe(2);
  });

  it("stays on the legacy reads after the downgrade and still receives events", async () => {
    let attentionCalls = 0;
    let vaultReads = 0;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        attentionCalls += 1;
        throw new Error("the frame is not valid JSON");
      }
      if (name === "approval_list") return [{ ...approval, seq: "1" }];
      if (name === "vault_list") {
        vaultReads += 1;
        return { entries: [], requests: [] };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.pending.a1).toBeTruthy());
    await settle(() => expect(vaultReads).toBe(1));

    // A second calibration uses the legacy reads directly; it does not probe
    // the unsupported command again.
    handlers().onSnapshot?.([], "3", false);
    await settle(() => expect(vaultReads).toBe(2));
    expect(attentionCalls).toBe(1);

    // The subscription the page still follows delivers a later approval.
    handlers().onEvent?.(
      event(
        "neha.approval.requested",
        {
          ...approval,
          approval: "a2",
          run: "r2",
          chat: "c2",
          bot: "b2",
          acting: "u1",
          action: "act-a2",
          summary: "the second approval",
          seq: "4",
        },
        "4",
      ),
    );
    await settle(() => expect(chatState.pending.a2?.summary).toBe("the second approval"));
    expect(chatState.attention.approvals.a2).toBe("c2");
  });

  it("calibrates and expires Board audience approvals and refreshes Board attention & content", async () => {
    let attentionCalls = 0;
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        attentionCalls += 1;
        return {
          items: [
            {
              kind: "approval",
              conversation: "board1",
              conversation_kind: "board",
              bot: "b2",
              run: "br1",
              id: "ab1",
              created_at: "2026-01-01T00:00:05.000Z",
              waiting_on: "u1",
              summary: "deploy board",
              approval: {
                approval: "ab1",
                conversation: "board1",
                bot: "b2",
                tool: "shell",
                summary: "deploy board",
                reason: "rule",
                cautions: [],
                waiting_on: "u1",
                decided: null,
                can_answer: true,
                direct: true,
              },
            },
          ],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const setBoardContentEvents = vi.fn();
    const { value, chatState, handlers } = runtimeWith(command, {
      isBoardConversation: (id) => id === "board1",
      setBoardContentEvents,
    });

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.groupApprovals.board1).toHaveLength(1));
    expect(value.attentionEntries()).toHaveLength(1);
    expect(value.attentionEntries()[0]?.conversationId).toBe("board1");
    expect(value.waitingBots()).toBe(1);

    // Expiring the Board audience approval prunes it and bumps Board content events.
    handlers().onEvent?.(
      event("neha.approval.expired", { approval: "ab1", conversation: "board1" }, "2"),
    );
    flush();
    expect(chatState.groupApprovals.board1).toBeUndefined();
    expect(value.attentionEntries()).toEqual([]);
    expect(setBoardContentEvents).toHaveBeenCalledTimes(1);

    // Live Board approval/question/vault/run-waiting events bump Board content events.
    handlers().onEvent?.(event("neha.run.started", { run: "br2", chat: "board1", bot: "b2" }, "3"));
    handlers().onEvent?.(
      event(
        "neha.run.waiting",
        { run: "br2", reason: "control_request", request: "tk1", text: "Sign in" },
        "4",
      ),
    );
    handlers().onEvent?.(
      event(
        "neha.vault.requested",
        {
          request: "vr1",
          run: "br2",
          chat: "board1",
          bot: "b2",
          acting: "u1",
          kind: "secret",
          name: "token",
          label: "API token",
          purpose: "Deploy",
        },
        "5",
      ),
    );
    handlers().onEvent?.(
      event(
        "neha.question.requested",
        {
          question: "bq1",
          message: "bm1",
          run: "br2",
          chat: "board1",
          bot: "b2",
          acting: "u1",
          step: 1,
          index: 0,
          call: "c1",
          input: { text: "Proceed?" },
          expires_at: null,
        },
        "6",
      ),
    );
    expect(setBoardContentEvents.mock.calls.length).toBeGreaterThanOrEqual(4);

    // Board grant/archive/delete events trigger debounced attention calibration.
    const before = attentionCalls;
    handlers().onEvent?.(
      event(
        "neha.board.grant_revoked",
        { board: "board1", principal: { kind: "user", id: "u1" } },
        "7",
      ),
    );
    await settle(() => expect(attentionCalls).toBeGreaterThan(before));
  });

  it("reports Board active lease and respects Board mute for desktop notifications", async () => {
    const presenceCalls: Array<{ conversation: string | null }> = [];
    const notify = vi.fn();
    const previousDesktop = window.nehaDesktop;
    const previousHasFocus = document.hasFocus;
    let focused = true;
    Object.defineProperty(document, "hasFocus", { configurable: true, value: () => focused });
    window.nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: async () => "Space",
      hostedRoot: async () => null,
      openYourSpaces: async () => ({ ok: true }),
      onSpaceAttention: () => () => {},
      notify,
    };
    try {
      const [currentView, setCurrentView] = createSignal<"chats" | "board">("chats");
      const [currentBoard, setCurrentBoard] = createSignal<string | null>(null);
      const command = vi.fn(async (name: string, args?: unknown) => {
        if (name === "notification_list") {
          return { mutes: [{ scope: { kind: "board", board: "board-muted" }, muted: true }] };
        }
        if (name === "presence_report") {
          presenceCalls.push(args as { conversation: string | null });
          return {};
        }
        if (name === "chat_list") return [chat];
        if (name === "group_list") return [];
        if (name === "attention_list") return { items: [] };
        throw new Error(`unexpected command ${name}`);
      });
      const { value, handlers } = runtimeWith(command, {
        view: currentView,
        activeBoardId: currentBoard,
        isBoardConversation: (id) => id === "board1" || id === "board-muted",
      });
      await value.startFollowing();
      await value.loadMutes();
      value.recordHooks.startPresence();

      // Opening a Board leases that Board conversation for push suppression.
      flush(() => {
        setCurrentBoard("board1");
        setCurrentView("board");
      });
      await settle(() =>
        expect(presenceCalls.some((call) => call.conversation === "board1")).toBe(true),
      );

      // Background window: a waiting notification on a muted Board is suppressed,
      // while an unmuted Board notifies.
      focused = false;
      handlers().onEvent?.(
        event(
          "neha.question.requested",
          {
            question: "qm1",
            message: "mm1",
            run: "rm1",
            chat: "board-muted",
            bot: "b1",
            acting: "u1",
            step: 1,
            index: 0,
            call: "c1",
            input: { text: "Muted?" },
            expires_at: null,
          },
          "2",
        ),
      );
      expect(notify).not.toHaveBeenCalled();

      handlers().onEvent?.(
        event(
          "neha.question.requested",
          {
            question: "qu1",
            message: "mu1",
            run: "ru1",
            chat: "board1",
            bot: "b1",
            acting: "u1",
            step: 1,
            index: 0,
            call: "c2",
            input: { text: "Unmuted?" },
            expires_at: null,
          },
          "3",
        ),
      );
      expect(notify).toHaveBeenCalledWith(expect.objectContaining({ chat: "board1" }));
    } finally {
      window.nehaDesktop = previousDesktop;
      Object.defineProperty(document, "hasFocus", {
        configurable: true,
        value: previousHasFocus,
      });
    }
  });

  it("evicts missing Groups and kind-matched Threads on authoritative roster refreshes without touching Boards", async () => {
    let currentGroups: Group[] = [group];
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return currentGroups;
      if (name === "attention_list") return { items: [] } satisfies AttentionListResult;
      throw new Error(`unexpected command ${name}`);
    });
    const { value, handlers } = runtimeWith(command);

    await value.startFollowing();
    // Seed cached Threads for a missing Chat, a missing Group, a kept Group, and a Board.
    value.threadCache.saveThread("c-gone", "t1", {
      kind: "chat",
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    value.threadCache.saveThread("g-gone", "t1", {
      kind: "group",
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    value.threadCache.saveGroup("g-gone", { summaries: [] });
    value.threadCache.saveThread("g1", "t1", {
      kind: "group",
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    value.threadCache.saveGroup("g1", { summaries: [] });
    value.threadCache.saveThread("board1", "t1", {
      kind: "board",
      messages: [],
      hasEarlierMessages: false,
      olderCursor: null,
    });

    handlers().onSnapshot?.([], "1", false);
    await settle(() => {
      expect(value.threadCache.getThread("c-gone", "t1")).toBeUndefined();
      expect(value.threadCache.getThread("g-gone", "t1")).toBeUndefined();
      expect(value.threadCache.getGroup("g-gone")).toBeUndefined();
    });
    // Kept Group and Board Threads survive Chat/Group roster eviction.
    expect(value.threadCache.getThread("g1", "t1")).toBeDefined();
    expect(value.threadCache.getGroup("g1")).toBeDefined();
    expect(value.threadCache.getThread("board1", "t1")).toBeDefined();

    // Removing g1 on a subsequent refreshGroups evicts g1 while keeping board1.
    currentGroups = [];
    await value.refreshGroups();
    expect(value.threadCache.getThread("g1", "t1")).toBeUndefined();
    expect(value.threadCache.getGroup("g1")).toBeUndefined();
    expect(value.threadCache.getThread("board1", "t1")).toBeDefined();
  });
  it("distinguishes an older Space's omitted waiting count from a modern omitted zero once capability is known", async () => {
    const response: AttentionListResult = { items: [] };
    const legacyCommand = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") return response;
      throw new Error(`unexpected command ${name}`);
    });
    const legacy = runtimeWith(legacyCommand);
    await legacy.value.startFollowing();
    legacy.handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(legacy.chatState.attentionLoaded).toBe(true));
    expect(legacy.chatState.attentionWaitingRequests).toBeNull();
    expect(legacy.chatState.attentionWaitingRequestsSupported).toBe(false);

    // A modern Space advertises its count when it is non-zero (or sends a
    // non-empty summons/task list); the real serde omits a zero count and
    // empty lists, so only that observed capability can read a later omission
    // as zero.
    let modernResponse: AttentionListResult = { items: [], waiting_requests: 1 };
    const modernCommand = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") return modernResponse;
      throw new Error(`unexpected command ${name}`);
    });
    const modern = runtimeWith(modernCommand);
    await modern.value.startFollowing();
    modern.handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(modern.chatState.attentionLoaded).toBe(true));
    expect(modern.chatState.attentionWaitingRequests).toBe(1);
    expect(modern.chatState.attentionWaitingRequestsSupported).toBe(true);

    modernResponse = { items: [] };
    modern.handlers().onEvent?.(summonDismissedEvent("5", "s1", null));
    await settle(() => expect(modern.chatState.attentionWaitingRequests).toBe(0));
    expect(modern.chatState.attentionWaitingRequestsSupported).toBe(true);
  });

  it("counts only confirmed unmuted local waits when the Space omits waiting_requests", async () => {
    const mutedItem = (id: string, run: string, message: string, text: string) =>
      ({
        ...chatQuestionItemFor(id, run, message),
        conversation: "g1",
        conversation_kind: "group",
        summary: text,
        question: {
          ...(chatQuestionItemFor(id, run, message).question as Record<string, unknown>),
          chat: "g1",
          input: { text },
        },
      }) as AttentionItem;
    const liveItem = (() => {
      const base = chatQuestionItemFor("q-live", "r-live", "m-live");
      return {
        ...base,
        summary: "Live question",
        question: {
          ...(base.question as Record<string, unknown>),
          input: { text: "Live question" },
        },
      } as AttentionItem;
    })();
    const mutedOne = mutedItem("q-muted-1", "r-m1", "m-m1", "Muted question one");
    const mutedTwo = mutedItem("q-muted-2", "r-m2", "m-m2", "Muted question two");

    let attention: AttentionListResult = { items: [mutedOne, mutedTwo, liveItem] };
    let mutesFail = true;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        if (mutesFail) throw new Error("notification_list unavailable");
        return { mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") return attention;
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));

    // No explicit count and no mute confirmation: unconfirmed candidates are
    // not a definite wait and are not previewed.
    expect(chatState.attentionWaitingRequests).toBeNull();
    expect(value.digestWaiting()).toBe(0);
    expect(value.digestWaitingPreviews()).toEqual([]);

    // A successful table confirms the Group mute; only the live Chat wait
    // counts and previews.
    mutesFail = false;
    await value.loadMutes();
    await settle(() => expect(value.digestWaiting()).toBe(1));
    expect(value.digestWaitingPreviews()).toEqual(["Live question"]);

    // Modern zero omission: every waiting item is muted and the Space omits
    // the zero count and empty lists. It stays zero before and after the
    // table confirms the mute.
    attention = { items: [mutedOne, mutedTwo] };
    await value.recordHooks.calibrate();
    await settle(() => expect(value.digestWaiting()).toBe(0));
    expect(value.digestWaitingPreviews()).toEqual([]);

    // Contrast: an explicit authoritative count is used as-is even while the
    // mute table is unconfirmed, while previews still wait for confirmation.
    const explicitCommand = vi.fn(async (name: string) => {
      if (name === "notification_list") throw new Error("notification_list unavailable");
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") return { items: [liveItem], waiting_requests: 1 };
      throw new Error(`unexpected command ${name}`);
    });
    const explicit = runtimeWith(explicitCommand);
    await explicit.value.startFollowing();
    explicit.handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(explicit.chatState.attentionLoaded).toBe(true));
    expect(explicit.value.digestWaiting()).toBe(1);
    expect(explicit.value.digestWaitingPreviews()).toEqual([]);
  });

  it("invalidates unmuted previews when the connection drops and restores them after a fresh read", async () => {
    const groupMuted = {
      ...chatQuestionItemFor("q-muted", "r-muted", "m-muted"),
      conversation: "g1",
      conversation_kind: "group",
      summary: "Muted question",
      question: {
        ...(chatQuestionItemFor("q-muted", "r-muted", "m-muted").question as Record<
          string,
          unknown
        >),
        chat: "g1",
        input: { text: "Muted question" },
      },
    } as AttentionItem;
    const liveBase = chatQuestionItemFor("q-live", "r-live", "m-live");
    const live = {
      ...liveBase,
      summary: "Live question",
      question: {
        ...(liveBase.question as Record<string, unknown>),
        input: { text: "Live question" },
      },
    } as AttentionItem;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        return { mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return { items: [groupMuted, live], waiting_requests: 1 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers, connection } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));

    // A dropped connection retires the old unmuted admission; the explicit
    // authoritative count remains, previews stay hidden until a fresh read.
    connection(false);
    await settle(() => expect(value.digestWaitingPreviews()).toEqual([]));
    expect(value.digestWaiting()).toBe(1);

    connection(true);
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));
    expect(value.digestWaiting()).toBe(1);
  });

  it("loads the resumed first snapshot's mute table without waiting for a second reconnect", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    const groupMuted = questionItemForTest("q-muted", "Muted question", "g1");
    const live = questionItemForTest("q-live", "Live question", "c1");
    const answers: ((list: NotificationList) => void)[] = [];
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        return new Promise<NotificationList>((resolve) => {
          answers.push(resolve);
        });
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return { items: [groupMuted, live], waiting_requests: 1 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);

    const following = value.startFollowing();
    await settle(() => expect(answers).toHaveLength(1));
    // The saved cursor makes the first frame a resumed snapshot that lands
    // while the opening mute read is still unsettled.
    handlers().onSnapshot?.([], "150", true);
    await settle(() => expect(answers).toHaveLength(2));
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(value.digestWaitingPreviews()).toEqual([]);

    // The old generation's answer arrives first and is discarded; the new
    // generation's read is already in flight and is not duplicated.
    answers[0]!({ mutes: [] });
    await settle(() => expect(answers).toHaveLength(2));
    expect(value.digestWaitingPreviews()).toEqual([]);
    answers[1]!({
      mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }],
    });
    await following;
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));
    expect(value.digestWaiting()).toBe(1);
  });

  it("re-reads the mute table after a cursor expiry and the resumed tail snapshot", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    const groupQuestion = questionItemForTest("q-muted", "Muted question", "g1");
    const live = questionItemForTest("q-live", "Live question", "c1");
    let table: NotificationList = {
      mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }],
    };
    let listReads = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        listReads += 1;
        return table;
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return { items: [groupQuestion, live], waiting_requests: 2 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "150", true);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));

    // The cursor expired and the Space's table no longer mutes g1; the
    // resubscribe's tail frame must not leave the old mute in force.
    table = { mutes: [] };
    const before = listReads;
    handlers().onCursorExpired?.();
    await settle(() => expect(listReads).toBe(before + 1));
    await settle(() => expect(value.digestWaitingPreviews()).toContain("Muted question"));
    handlers().onSnapshot?.([], "tail", true);
    await settle(() => expect(value.digestWaitingPreviews()).toContain("Muted question"));
  });

  it("re-reads the mute table when the first read answers after a reconnect", async () => {
    const groupMuted = questionItemForTest("q-muted", "Muted question", "g1");
    const live = questionItemForTest("q-live", "Live question", "c1");
    let releaseFirst!: (list: NotificationList) => void;
    let calls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        calls += 1;
        if (calls === 1) {
          return new Promise<NotificationList>((resolve) => {
            releaseFirst = resolve;
          });
        }
        return { mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return { items: [groupMuted, live], waiting_requests: 1 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers, connection } = runtimeWith(command);

    const following = value.startFollowing();
    await settle(() => expect(calls).toBe(1));
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(value.digestWaitingPreviews()).toEqual([]);

    connection(false);
    connection(true);
    // The old read answers for the previous generation: it is dropped, and a
    // fresh read is issued without waiting for another reconnect.
    releaseFirst({ mutes: [] });
    await following;
    await settle(() => expect(calls).toBe(2));
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));
    expect(value.digestWaiting()).toBe(1);
  });

  it("defers an older Space's away qualification until the mute table confirms", async () => {
    let releaseMutes!: (list: NotificationList) => void;
    let listCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        listCalls += 1;
        return new Promise<NotificationList>((resolve) => {
          releaseMutes = resolve;
        });
      }
      if (name === "digest_snapshot") {
        return {
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Two waits.",
          summary_source: "fallback",
          fingerprint: "fp-legacy",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        return {
          items: [
            legacyQuestionForTest("q1", "First question"),
            legacyQuestionForTest("q2", "Second question"),
          ],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const following = value.startFollowing();
    await settle(() => expect(listCalls).toBe(1));
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(chatState.attentionWaitingRequests).toBeNull();
    expect(value.digestWaiting()).toBe(0);
    expect(value.digestWaitingUnknown()).toBe(2);

    // The away trigger arrives before the mute table answers: it is parked,
    // not consumed, and no card or count is rendered.
    await value.digestRefresh("away");
    expect(command.mock.calls.filter(([name]) => name === "digest_snapshot")).toHaveLength(0);
    expect(chatState.digest).toBeNull();

    releaseMutes({ mutes: [] });
    await following;
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-legacy"));
    expect(value.digestWaiting()).toBe(2);
    expect(value.digestWaitingUnknown()).toBe(0);
  });

  it("keeps an older Space batch parked through a reconnect until the table confirms", async () => {
    let mutesHeld = false;
    let releaseMutes!: (list: NotificationList) => void;
    let snapshotCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        if (!mutesHeld) return { mutes: [] };
        return new Promise<NotificationList>((resolve) => {
          releaseMutes = resolve;
        });
      }
      if (name === "digest_snapshot") {
        snapshotCalls += 1;
        return {
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Two waits.",
          summary_source: "fallback",
          fingerprint: "fp-legacy",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        return {
          items: [
            legacyQuestionForTest("q1", "First question"),
            legacyQuestionForTest("q2", "Second question"),
          ],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await value.digestRefresh("away");
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-legacy"));
    expect(snapshotCalls).toBe(1);

    // Reconnect invalidates the old unmute proof while the new mute read is
    // still held: the unrevoked batch is parked (hidden by the surface gate),
    // not retired, and no count is invented from unknown candidates.
    mutesHeld = true;
    handlers().onSnapshot?.([], "2", true);
    await settle(() => expect(value.digestWaitingUnknown()).toBe(2));
    expect(value.digestWaiting()).toBe(0);
    expect(chatState.digest?.fingerprint).toBe("fp-legacy");

    mutesHeld = false;
    releaseMutes({ mutes: [] });
    await settle(() => expect(value.digestWaiting()).toBe(2));
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-legacy"));
    expect(snapshotCalls).toBe(2);
  });

  it("never opens an older Space card for fully muted waits", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        return { mutes: [{ scope: { kind: "space" }, muted: true }] };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        return {
          items: [
            legacyQuestionForTest("q1", "First question"),
            legacyQuestionForTest("q2", "Second question"),
          ],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(value.digestWaiting()).toBe(0);
    expect(value.digestWaitingUnknown()).toBe(0);
    await value.digestRefresh("away");
    expect(chatState.digest).toBeNull();
    expect(command.mock.calls.filter(([name]) => name === "digest_snapshot")).toHaveLength(0);
  });

  it("folds a resumed page's historical unmute before reading the new mute table", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    const aMuted = questionItemForTest("a-muted", "Muted question", "g1");
    const zLive = questionItemForTest("z-live", "Live question", "c1");
    const answers: ((list: NotificationList) => void)[] = [];
    let listCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        listCalls += 1;
        return new Promise<NotificationList>((resolve) => answers.push(resolve));
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return { items: [aMuted, zLive], waiting_requests: 1 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const following = value.startFollowing();
    await settle(() => expect(answers).toHaveLength(1));

    // Resume page 150 carries a historical unmute of g1; the table read now
    // reflects a newer mute frame that has not arrived as an event yet.
    handlers().onSnapshot?.(
      [
        event(
          "neha.notification.muted",
          { user: "u1", scope: { kind: "group", group: "g1" }, muted: false },
          "150",
        ),
      ],
      "150",
      true,
    );
    await settle(() => expect(answers).toHaveLength(2));
    await settle(() => expect(chatState.attentionLoaded).toBe(true));

    // The old opening read answers first (empty) and belongs to the old
    // generation; the new read still answers with the current muted table.
    answers[0]!({ mutes: [] });
    await settle(() => expect(answers).toHaveLength(2));
    answers[1]!({ mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] });
    await following;
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));
    expect(value.digestWaiting()).toBe(1);
    expect(value.digestWaitingUnknown()).toBe(0);
    expect(listCalls).toBe(2);
  });

  it("ignores a historical unmute on a gap page while the new mute table is unconfirmed", async () => {
    let tableCalls = 0;
    const tableReleases: ((list: NotificationList) => void)[] = [];
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        tableCalls += 1;
        if (tableCalls === 1) {
          return {
            mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }],
          } satisfies NotificationList;
        }
        return new Promise<NotificationList>((resolve) => {
          tableReleases.push(resolve);
        });
      }
      if (name === "attention_list") {
        return {
          items: [questionItemForTest("g-q", "Group question", "g1")],
        } satisfies AttentionListResult;
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const following = value.startFollowing();
    await following;
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(value.digestWaiting()).toBe(0);
    expect(value.digestWaitingPreviews()).toEqual([]);

    // A gap page (resumed=false) replays a historical unmute of g1 while the
    // new generation's mute table is still held. It must not admit the wait.
    handlers().onSnapshot?.(
      [
        event(
          "neha.notification.muted",
          { user: "u1", scope: { kind: "group", group: "g1" }, muted: false },
          "2",
        ),
      ],
      "32",
      false,
    );
    await settle(() => expect(tableCalls).toBe(2));
    await flush();
    await flush();
    const groupScope = { kind: "group", group: "g1" } as const;
    expect(value.notificationMuteState(groupScope)).toBe("muted");
    expect(value.notificationMuteCurrent(groupScope)).toBe(false);
    expect(value.digestWaiting()).toBe(0);
    expect(value.digestWaitingPreviews()).toEqual([]);

    // The fresh table confirms the unmute; only then does the wait admit.
    tableReleases.shift()?.({ mutes: [] });
    await settle(() => expect(value.digestWaiting()).toBe(1));
    await settle(() => expect(value.notificationMuteState(groupScope)).toBe("unmuted"));
    expect(value.notificationMuteCurrent(groupScope)).toBe(true);
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Group question"]));
  });

  it("lets a mute event sent after the generation read win over its stale table answer", async () => {
    localStorage.setItem(CURSOR_KEY, "146");
    const aMuted = questionItemForTest("a-muted", "Muted question", "g1");
    const zLive = questionItemForTest("z-live", "Live question", "c1");
    const answers: ((list: NotificationList) => void)[] = [];
    let listCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        listCalls += 1;
        return new Promise<NotificationList>((resolve) => answers.push(resolve));
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return { items: [aMuted, zLive], waiting_requests: 1 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const following = value.startFollowing();
    await settle(() => expect(answers).toHaveLength(1));
    handlers().onSnapshot?.([], "150", true);
    await settle(() => expect(answers).toHaveLength(2));
    await settle(() => expect(chatState.attentionLoaded).toBe(true));

    // The unmute event lands after the generation's read was sent; the table
    // answer still carries the older muted row and must not roll it back.
    value.handleRecordEvent(
      event(
        "neha.notification.muted",
        { user: "u1", scope: { kind: "group", group: "g1" }, muted: false },
        "151",
      ),
    );
    answers[1]!({ mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] });
    await settle(() =>
      expect(value.digestWaitingPreviews()).toEqual(["Muted question", "Live question"]),
    );
    expect(value.digestWaiting()).toBe(2);

    // Releasing the old read after the current table already succeeded must
    // not trigger a third notification_list read.
    answers[0]!({ mutes: [] });
    await following;
    await settle(() => expect(listCalls).toBe(2));
    expect(value.digestWaitingPreviews()).toEqual(["Muted question", "Live question"]);
  });

  for (const variant of [
    {
      name: "reverse historical mute and empty table",
      pageMuted: true,
      oldTable: [] as NotificationList["mutes"],
      newTable: [] as NotificationList["mutes"],
      waiting: 2,
      previews: ["Muted question", "Live question"],
    },
    {
      name: "both reads mute the historical unmute",
      pageMuted: false,
      oldTable: [
        { scope: { kind: "group", group: "g1" }, muted: true },
      ] as NotificationList["mutes"],
      newTable: [
        { scope: { kind: "group", group: "g1" }, muted: true },
      ] as NotificationList["mutes"],
      waiting: 1,
      previews: ["Live question"],
    },
  ]) {
    it(`merges a resumed page history: ${variant.name}`, async () => {
      localStorage.setItem(CURSOR_KEY, "146");
      const aMuted = questionItemForTest("a-muted", "Muted question", "g1");
      const zLive = questionItemForTest("z-live", "Live question", "c1");
      const answers: ((list: NotificationList) => void)[] = [];
      const command = vi.fn(async (name: string) => {
        if (name === "notification_list") {
          return new Promise<NotificationList>((resolve) => answers.push(resolve));
        }
        const base = baseCommands(name);
        if (base !== undefined) return base;
        if (name === "chat_list") return [chat];
        if (name === "group_list") return [group];
        if (name === "attention_list") {
          return {
            items: [aMuted, zLive],
            waiting_requests: variant.waiting,
          } satisfies AttentionListResult;
        }
        throw new Error(`unexpected command ${name}`);
      });
      const { value, chatState, handlers } = runtimeWith(command);
      const following = value.startFollowing();
      await settle(() => expect(answers).toHaveLength(1));
      handlers().onSnapshot?.(
        [
          event(
            "neha.notification.muted",
            { user: "u1", scope: { kind: "group", group: "g1" }, muted: variant.pageMuted },
            "150",
          ),
        ],
        "150",
        true,
      );
      await settle(() => expect(answers).toHaveLength(2));
      await settle(() => expect(chatState.attentionLoaded).toBe(true));
      answers[0]!({ mutes: variant.oldTable });
      await settle(() => expect(answers).toHaveLength(2));
      answers[1]!({ mutes: variant.newTable });
      await following;
      await settle(() => expect(value.digestWaitingPreviews()).toEqual(variant.previews));
      expect(value.digestWaiting()).toBe(variant.waiting);
      expect(value.digestWaitingUnknown()).toBe(0);
    });
  }

  it("attributes a post-projection mute when the table lands after the projection", async () => {
    const groupOnly = questionItemForTest("g-only", "Group question", "g1");
    let releaseMutes!: (list: NotificationList) => void;
    let listCalls = 0;
    let refuseAttention = false;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        listCalls += 1;
        return new Promise<NotificationList>((resolve) => {
          releaseMutes = resolve;
        });
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        if (refuseAttention) throw new Error("attention_list unavailable");
        return { items: [groupOnly], waiting_requests: 1 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const following = value.startFollowing();
    await settle(() => expect(listCalls).toBe(1));
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(value.digestWaiting()).toBe(1);
    expect(value.digestWaitingPreviews()).toEqual([]);

    // The table lands after the projection and confirms the scope unmuted.
    releaseMutes({ mutes: [] });
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Group question"]));
    await following;

    // A mute event after that is attributable to the stale explicit count
    // even when the queued attention refresh fails.
    refuseAttention = true;
    value.handleRecordEvent(
      event(
        "neha.notification.muted",
        { user: "u1", scope: { kind: "group", group: "g1" }, muted: true },
        "2",
      ),
    );
    await settle(() => expect(value.digestWaiting()).toBe(0));
    expect(value.digestWaitingPreviews()).toEqual([]);
  });

  it("counts only confirmed post-projection mutes and keeps a pending write neutral", async () => {
    const groupOnly = questionItemForTest("g-only", "Group question", "g1");
    let serverMuted = false;
    let refuseAttention = false;
    let finishWrite: (ok: boolean) => void = () => {};
    const command = vi.fn(async (name: string, args?: unknown) => {
      if (name === "notification_list") {
        return {
          mutes: serverMuted ? [{ scope: { kind: "group", group: "g1" }, muted: true }] : [],
        };
      }
      if (name === "notification_mute") {
        await new Promise<void>((resolve, reject) => {
          finishWrite = (ok) => (ok ? resolve() : reject(new Error("refused")));
        });
        serverMuted = true;
        return args;
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        if (refuseAttention) throw new Error("attention_list unavailable");
        return {
          items: [groupOnly],
          waiting_requests: serverMuted ? 0 : 1,
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Group question"]));
    expect(value.digestWaiting()).toBe(1);

    // A pending write hides the preview immediately but is not a confirmed
    // change: the effective count stays one and the round is not cleared.
    refuseAttention = true;
    const pending = value.setNotificationMuted({ kind: "group", group: "g1" }, true);
    await settle(() => expect(value.digestWaitingPreviews()).toEqual([]));
    expect(value.digestWaiting()).toBe(1);
    expect(value.digestWaitingUnknown()).toBe(0);

    // Accepting the write is a confirmed post-projection mute and explains
    // the stale explicit count even while the attention refresh fails.
    finishWrite(true);
    await expect(pending).resolves.toBe(true);
    await settle(() => expect(value.digestWaiting()).toBe(0));
    expect(value.digestWaitingPreviews()).toEqual([]);
  });

  it("rolls a refused mute write back to the visible count", async () => {
    const groupOnly = questionItemForTest("g-only", "Group question", "g1");
    let finishWrite: (ok: boolean) => void = () => {};
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") return { mutes: [] };
      if (name === "notification_mute") {
        await new Promise<void>((resolve, reject) => {
          finishWrite = (ok) => (ok ? resolve() : reject(new Error("refused")));
        });
        return {};
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return { items: [groupOnly], waiting_requests: 1 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Group question"]));

    const pending = value.setNotificationMuted({ kind: "group", group: "g1" }, true);
    await settle(() => expect(value.digestWaitingPreviews()).toEqual([]));
    expect(value.digestWaiting()).toBe(1);
    finishWrite(false);
    await expect(pending).resolves.toBe(false);
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Group question"]));
    expect(value.digestWaiting()).toBe(1);
  });

  it("revokes a shown legacy batch when its members were all replaced", async () => {
    let items = [
      legacyQuestionForTest("q1", "First question"),
      legacyQuestionForTest("q2", "Second question"),
    ];
    let mutesHeld = false;
    let releaseMutes!: (list: NotificationList) => void;
    let snapshotCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        if (!mutesHeld) return { mutes: [] };
        return new Promise<NotificationList>((resolve) => {
          releaseMutes = resolve;
        });
      }
      if (name === "digest_snapshot") {
        snapshotCalls += 1;
        return {
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Two waits.",
          summary_source: "fallback",
          fingerprint: "fp-legacy",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        return { items } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await value.digestRefresh("away");
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-legacy"));
    value.digestReportShown("fp-legacy");
    expect(snapshotCalls).toBe(1);

    // Reconnect with a held mute table; the projection now holds only a new
    // member. While unconfirmed the batch parks, then revokes on confirmation.
    mutesHeld = true;
    items = [legacyQuestionForTest("x1", "Replacement question")];
    handlers().onSnapshot?.([], "2", true);
    await settle(() => expect(value.digestWaitingUnknown()).toBe(1));
    expect(chatState.digest?.fingerprint).toBe("fp-legacy");

    mutesHeld = false;
    releaseMutes({ mutes: [] });
    await settle(() => expect(chatState.digest).toBeNull());
    expect(snapshotCalls).toBe(1);
  });

  it("keeps a shown legacy batch when an original member remains", async () => {
    let items = [
      legacyQuestionForTest("q1", "First question"),
      legacyQuestionForTest("q2", "Second question"),
    ];
    let mutesHeld = false;
    let releaseMutes!: (list: NotificationList) => void;
    let snapshotCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        if (!mutesHeld) return { mutes: [] };
        return new Promise<NotificationList>((resolve) => {
          releaseMutes = resolve;
        });
      }
      if (name === "digest_snapshot") {
        snapshotCalls += 1;
        return {
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Two waits.",
          summary_source: "fallback",
          fingerprint: "fp-legacy",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        return { items } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await value.digestRefresh("away");
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-legacy"));
    value.digestReportShown("fp-legacy");

    mutesHeld = true;
    items = [legacyQuestionForTest("q1", "First question")];
    handlers().onSnapshot?.([], "2", true);
    await settle(() => expect(value.digestWaitingUnknown()).toBe(1));
    mutesHeld = false;
    releaseMutes({ mutes: [] });
    await settle(() => expect(value.digestWaiting()).toBe(1));
    expect(chatState.digest?.fingerprint).toBe("fp-legacy");
    expect(snapshotCalls).toBe(1);
  });

  it("does not open a deferred legacy trigger after all its members were replaced", async () => {
    let items = [
      legacyQuestionForTest("q1", "First question"),
      legacyQuestionForTest("q2", "Second question"),
    ];
    let releaseMutes!: (list: NotificationList) => void;
    let listCalls = 0;
    let attentionCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        listCalls += 1;
        if (listCalls === 1) return { mutes: [] };
        return new Promise<NotificationList>((resolve) => {
          releaseMutes = resolve;
        });
      }
      if (name === "digest_snapshot") {
        return {
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Two waits.",
          summary_source: "fallback",
          fingerprint: "fp-legacy",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        attentionCalls += 1;
        return { items } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const following = value.startFollowing();
    await settle(() => expect(listCalls).toBe(1));
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));

    // A resumed page starts a new generation while the mute table is held;
    // the away trigger is deferred against the original two members.
    handlers().onSnapshot?.([], "2", true);
    await settle(() => expect(listCalls).toBe(2));
    await value.digestRefresh("away");
    expect(chatState.digest).toBeNull();

    // Both original members are replaced; a record event triggers a plain
    // attention_list calibration that confirms the new batch, but the old
    // away trigger must not open a card for it.
    items = [
      legacyQuestionForTest("x1", "Replacement one"),
      legacyQuestionForTest("x2", "Replacement two"),
    ];
    value.handleRecordEvent(summonDismissedEvent("3"));
    await settle(() => expect(attentionCalls).toBeGreaterThan(1));
    await settle(() =>
      expect(Object.keys(chatState.attention.questions).sort()).toEqual(["x1", "x2"]),
    );
    await settle(() => expect(value.digestWaitingUnknown()).toBe(2));
    releaseMutes({ mutes: [] });
    await following;
    await settle(() => expect(value.digestWaiting()).toBe(2));
    expect(chatState.digest).toBeNull();
    expect(command.mock.calls.filter(([name]) => name === "digest_snapshot")).toHaveLength(0);
  });

  for (const order of ["page-before-table", "table-before-page"] as const) {
    it(`keeps a two-page historical unmute from blocking the new mute table (${order})`, async () => {
      localStorage.setItem(CURSOR_KEY, "146");
      const aMuted = questionItemForTest("a-muted", "Muted question", "g1");
      const zLive = questionItemForTest("z-live", "Live question", "c1");
      const tableAnswers: ((list: NotificationList) => void)[] = [];
      let releaseFirstAttention!: (result: AttentionListResult) => void;
      let attentionCalls = 0;
      const command = vi.fn(async (name: string) => {
        if (name === "notification_list") {
          return new Promise<NotificationList>((resolve) => {
            tableAnswers.push(resolve);
          });
        }
        if (name === "attention_list") {
          attentionCalls += 1;
          if (attentionCalls === 1) {
            return new Promise<AttentionListResult>((resolve) => {
              releaseFirstAttention = resolve;
            });
          }
          return {
            items: [aMuted, zLive],
            waiting_requests: 1,
          } satisfies AttentionListResult;
        }
        const base = baseCommands(name);
        if (base !== undefined) return base;
        if (name === "chat_list") return [chat];
        if (name === "group_list") return [group];
        throw new Error(`unexpected command ${name}`);
      });
      const { value, chatState, handlers } = runtimeWith(command);
      const following = value.startFollowing();
      await settle(() => expect(tableAnswers).toHaveLength(1));

      // Page 149 starts a generation and its calibration while the first page
      // is still reading.
      handlers().onSnapshot?.([], "149", true);
      await settle(() => expect(attentionCalls).toBe(1));
      await settle(() => expect(tableAnswers).toHaveLength(2));

      // Page 150 replays a historical unmute of g1 while calibration 1 is
      // still in flight. The old calibration's replay must not fold it again.
      handlers().onSnapshot?.(
        [
          event(
            "neha.notification.muted",
            { user: "u1", scope: { kind: "group", group: "g1" }, muted: false },
            "150",
          ),
        ],
        "150",
        true,
      );
      await settle(() => expect(tableAnswers).toHaveLength(3));

      if (order === "table-before-page") {
        // The current table answers before calibration 2 starts.
        tableAnswers[2]!({ mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] });
        await flush();
        releaseFirstAttention({ items: [aMuted, zLive], waiting_requests: 1 });
      } else {
        // Calibration 1 finishes and calibration 2 starts before the table
        // answers; the late table backfills the projection.
        releaseFirstAttention({ items: [aMuted, zLive], waiting_requests: 1 });
        await settle(() => expect(attentionCalls).toBe(2));
        await flush();
        tableAnswers[2]!({ mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] });
      }
      await flush();
      tableAnswers[0]!({ mutes: [] });
      tableAnswers[1]!({ mutes: [] });
      await following;
      await settle(() => expect(chatState.attentionLoaded).toBe(true));
      await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));
      expect(value.digestWaiting()).toBe(1);
      expect(value.digestWaitingUnknown()).toBe(0);
    });
  }

  it("keeps a reverse historical Space mute from consuming a deferred away trigger", async () => {
    const gOnly = questionItemForTest("g-only", "Group question", "g1");
    const done = { task: "t1", board: "bd1", seq: "10", state: "completed" } as never;
    let releaseMutes!: (list: NotificationList) => void;
    let listCalls = 0;
    let snapshotCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        listCalls += 1;
        if (listCalls === 1) return { mutes: [] };
        return new Promise<NotificationList>((resolve) => {
          releaseMutes = resolve;
        });
      }
      if (name === "digest_snapshot") {
        snapshotCalls += 1;
        return {
          waiting: 1,
          unread_outcomes: 1,
          backlog: 2,
          summary: "One wait.",
          summary_source: "fallback",
          fingerprint: "fp-space",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        return {
          items: [gOnly],
          recent_outcomes: [done],
          waiting_requests: 1,
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const following = value.startFollowing();
    await settle(() => expect(listCalls).toBe(1));
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await settle(() => expect(value.digestWaiting()).toBe(1));

    // A resumed page carries an old Space mute while the new table is held;
    // the trigger is judged against the fresh table rather than lost.
    handlers().onSnapshot?.(
      [
        event(
          "neha.notification.muted",
          { user: "u1", scope: { kind: "space" }, muted: true },
          "150",
        ),
      ],
      "150",
      true,
    );
    await settle(() => expect(listCalls).toBe(2));
    await value.digestRefresh("away");
    expect(value.digestWaitingPreviews()).toEqual([]);
    releaseMutes({ mutes: [] });
    await following;
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Group question"]));
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-space"));
    expect(snapshotCalls).toBe(1);
  });

  it("drops an older attention count that crossed a newer mute event and keeps the cleared result", async () => {
    const gOnly = questionItemForTest("g-only", "Group question", "g1");
    const done = [
      { task: "t1", board: "bd1", seq: "10", state: "completed" } as never,
      { task: "t2", board: "bd1", seq: "11", state: "completed" } as never,
    ];
    let serverMuted = false;
    let releaseStale!: (result: AttentionListResult) => void;
    let attentionCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        return {
          mutes: serverMuted ? [{ scope: { kind: "group", group: "g1" }, muted: true }] : [],
        };
      }
      if (name === "digest_snapshot") {
        return {
          waiting: serverMuted ? 0 : 1,
          unread_outcomes: 2,
          backlog: serverMuted ? 2 : 3,
          summary: "Done.",
          summary_source: "fallback",
          fingerprint: "fp-zero",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        attentionCalls += 1;
        if (attentionCalls === 1) {
          return {
            items: [gOnly],
            recent_outcomes: done,
            waiting_requests: 1,
          } satisfies AttentionListResult;
        }
        if (attentionCalls === 2) {
          // The Space computed this count before the mute event arrived; its
          // delivery is held until after the user's confirmed zero.
          return new Promise<AttentionListResult>((resolve) => {
            releaseStale = resolve;
          });
        }
        return {
          items: [gOnly],
          recent_outcomes: done,
          waiting_requests: 0,
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const following = value.startFollowing();
    await following;
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(attentionCalls).toBe(1));
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Group question"]));
    await value.digestRefresh("away");
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-zero"));
    value.digestReportShown("fp-zero");

    // An unrelated event starts a calibration; the server's stale count is
    // computed and held. Then the newer mute arrives and clears the wait.
    value.handleRecordEvent(summonDismissedEvent("5"));
    await settle(() => expect(attentionCalls).toBe(2));
    serverMuted = true;
    value.handleRecordEvent(
      event(
        "neha.notification.muted",
        { user: "u1", scope: { kind: "group", group: "g1" }, muted: true },
        "6",
      ),
    );
    await settle(() => expect(value.digestWaiting()).toBe(0));
    expect(value.digestWaitingPreviews()).toEqual([]);

    // Releasing the older count must not flip the confirmed zero back to one.
    releaseStale({ items: [gOnly], recent_outcomes: done, waiting_requests: 1 });
    await settle(() => expect(attentionCalls).toBe(3));
    await settle(() => expect(value.digestWaiting()).toBe(0));
    expect(value.digestWaitingPreviews()).toEqual([]);
    expect(value.digestWaitingUnknown()).toBe(0);
    await following;
  });

  it("does not subtract a scope the Space already excluded when a repeated mute lands during a read", async () => {
    const gMuted = questionItemForTest("a-muted", "Muted question", "g1");
    const live = questionItemForTest("z-live", "Live question", "c1");
    let releaseStale!: (result: AttentionListResult) => void;
    let attentionCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        return { mutes: [{ scope: { kind: "group", group: "g1" }, muted: true }] };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [group];
      if (name === "attention_list") {
        attentionCalls += 1;
        if (attentionCalls === 2) {
          return new Promise<AttentionListResult>((resolve) => {
            releaseStale = resolve;
          });
        }
        return {
          items: [gMuted, live],
          waiting_requests: 1,
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    const following = value.startFollowing();
    await following;
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(attentionCalls).toBe(1));
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));
    expect(value.digestWaiting()).toBe(1);

    value.handleRecordEvent(summonDismissedEvent("5"));
    await settle(() => expect(attentionCalls).toBe(2));
    // Another device repeats the already-effective mute while the read is in
    // flight. The Space's count (one live wait) already excludes g1.
    value.handleRecordEvent(
      event(
        "neha.notification.muted",
        { user: "u1", scope: { kind: "group", group: "g1" }, muted: true },
        "6",
      ),
    );
    await settle(() => expect(value.digestWaiting()).toBe(1));
    releaseStale({ items: [gMuted, live], waiting_requests: 1 });
    await settle(() => expect(attentionCalls).toBe(3));
    await settle(() => expect(value.digestWaitingPreviews()).toEqual(["Live question"]));
    expect(value.digestWaiting()).toBe(1);
    expect(value.digestWaitingUnknown()).toBe(0);
    await following;
  });

  for (const modern of [false, true]) {
    it(`revokes a frozen first digest snapshot when the batch is fully replaced (${modern ? "modern" : "legacy"})`, async () => {
      let items = modern
        ? [
            questionItemForTest("q1", "First question", "c1"),
            questionItemForTest("q2", "Second question", "c1"),
          ]
        : [
            legacyQuestionForTest("q1", "First question"),
            legacyQuestionForTest("q2", "Second question"),
          ];
      let releaseMutes!: (list: NotificationList) => void;
      let releaseSnapshot!: (value: unknown) => void;
      let listCalls = 0;
      let snapshotCalls = 0;
      let frozen = true;
      let opening: Promise<void> | null = null;
      const command = vi.fn(async (name: string) => {
        if (name === "notification_list") {
          listCalls += 1;
          if (!modern && listCalls === 1) {
            return new Promise<NotificationList>((resolve) => {
              releaseMutes = resolve;
            });
          }
          return { mutes: [] };
        }
        if (name === "digest_snapshot") {
          snapshotCalls += 1;
          if (frozen) {
            frozen = false;
            return new Promise((resolve) => {
              releaseSnapshot = resolve;
            });
          }
          return {
            waiting: 2,
            unread_outcomes: 0,
            backlog: 2,
            summary: "Fresh.",
            summary_source: "fallback",
            fingerprint: "fresh-x",
            computer_updates: [],
          };
        }
        const base = baseCommands(name);
        if (base !== undefined) return base;
        if (name === "chat_list") return [chat];
        if (name === "group_list") return [];
        if (name === "attention_list") {
          return modern
            ? ({ items, waiting_requests: 2 } satisfies AttentionListResult)
            : ({ items } satisfies AttentionListResult);
        }
        throw new Error(`unexpected command ${name}`);
      });
      const { value, chatState, handlers } = runtimeWith(command);
      const following = value.startFollowing();
      await settle(() => expect(listCalls).toBe(1));
      handlers().onSnapshot?.([], "1", false);
      await settle(() => expect(chatState.attentionLoaded).toBe(true));
      if (modern) {
        await settle(() => expect(value.digestWaiting()).toBe(2));
        await following;
        opening = value.digestRefresh("away");
      } else {
        releaseMutes({ mutes: [] });
        await following;
        await settle(() => expect(value.digestWaiting()).toBe(2));
        opening = value.digestRefresh("away");
      }

      // The away qualification passed and the first snapshot read is on the
      // wire, frozen with its old answer.
      await settle(() => expect(snapshotCalls).toBe(1));

      // An unrelated calibration fully replaces the batch before the frozen
      // response lands. The old response must not open a card for x1/x2.
      items = modern
        ? [
            questionItemForTest("x1", "Replacement one", "c1"),
            questionItemForTest("x2", "Replacement two", "c1"),
          ]
        : [
            legacyQuestionForTest("x1", "Replacement one"),
            legacyQuestionForTest("x2", "Replacement two"),
          ];
      value.handleRecordEvent(summonDismissedEvent("5"));
      await settle(() =>
        expect(Object.keys(chatState.attention.questions).sort()).toEqual(["x1", "x2"]),
      );
      await settle(() => expect(value.digestWaitingUnknown()).toBe(0));
      releaseSnapshot({
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        summary: "Frozen.",
        summary_source: "fallback",
        fingerprint: "frozen-A",
        computer_updates: [],
      });
      await (opening ?? Promise.resolve());
      await flush();
      expect(chatState.digest).toBeNull();
      expect(snapshotCalls).toBe(1);

      // A fresh legitimate trigger can still open a card for the new batch.
      await value.digestRefresh("away");
      await settle(() => expect(chatState.digest?.fingerprint).toBe("fresh-x"));
      expect(snapshotCalls).toBe(2);
    });
  }

  it("revokes an in-flight background refresh when a shown legacy batch is replaced", async () => {
    let items = [
      legacyQuestionForTest("q1", "First question"),
      legacyQuestionForTest("q2", "Second question"),
    ];
    let mutesHeld = false;
    let releaseMutes!: (list: NotificationList) => void;
    let releaseRefresh!: (value: unknown) => void;
    let snapshotCalls = 0;
    let refreshFrozen = false;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") {
        if (!mutesHeld) return { mutes: [] };
        return new Promise<NotificationList>((resolve) => {
          releaseMutes = resolve;
        });
      }
      if (name === "digest_snapshot") {
        snapshotCalls += 1;
        if (snapshotCalls === 1) {
          return {
            waiting: 2,
            unread_outcomes: 0,
            backlog: 2,
            summary: "Two waits.",
            summary_source: "fallback",
            fingerprint: "fp-legacy",
            computer_updates: [],
          };
        }
        if (!refreshFrozen) {
          refreshFrozen = true;
          return new Promise((resolve) => {
            releaseRefresh = resolve;
          });
        }
        return {
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Two waits.",
          summary_source: "fallback",
          fingerprint: "fp-legacy",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        return { items } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await value.digestRefresh("away");
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-legacy"));
    value.digestReportShown("fp-legacy");
    expect(snapshotCalls).toBe(1);

    // A background refresh is in flight when the reconnect replaces the batch.
    const refreshing = value.digestRefresh("refresh");
    await settle(() => expect(snapshotCalls).toBe(2));
    mutesHeld = true;
    items = [legacyQuestionForTest("x1", "Replacement question")];
    handlers().onSnapshot?.([], "2", true);
    await settle(() => expect(value.digestWaitingUnknown()).toBe(1));
    mutesHeld = false;
    releaseMutes({ mutes: [] });
    await settle(() => expect(chatState.digest).toBeNull());
    expect(value.digestShownFingerprint()).toBeNull();

    releaseRefresh({
      waiting: 2,
      unread_outcomes: 0,
      backlog: 2,
      summary: "Two waits.",
      summary_source: "fallback",
      fingerprint: "fp-legacy",
      computer_updates: [],
    });
    await refreshing;
    await flush();
    expect(chatState.digest).toBeNull();
    expect(value.digestShownFingerprint()).toBeNull();
    expect(snapshotCalls).toBe(2);
  });

  it("keeps an away return across a reconnect until the new projection lands", async () => {
    const start = new Date("2026-01-01T09:00:00Z").getTime();
    vi.setSystemTime(start);
    localStorage.removeItem("neha.attention.lastActive.v1:u1");
    let items = [
      questionItemForTest("q1", "First question", "c1"),
      questionItemForTest("q2", "Second question", "c1"),
    ];
    let snapshotCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") return { mutes: [] };
      if (name === "digest_snapshot") {
        snapshotCalls += 1;
        return {
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Two waits.",
          summary_source: "fallback",
          fingerprint: "fp-new-batch",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        return { items, waiting_requests: 2 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers, connection } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await settle(() => expect(value.digestWaiting()).toBe(2));
    expect(chatState.digest).toBeNull();

    flush(() => window.dispatchEvent(new Event("blur")));
    vi.setSystemTime(start + 16 * 60_000);
    connection(false);
    items = [
      questionItemForTest("x1", "Replacement one", "c1"),
      questionItemForTest("x2", "Replacement two", "c1"),
    ];
    flush(() => window.dispatchEvent(new Event("focus")));
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(snapshotCalls).toBe(0);
    expect(chatState.digest).toBeNull();

    // The connection returns before the first recovery page: the trigger
    // still waits for the recovery projection instead of using q1/q2.
    connection(true);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(snapshotCalls).toBe(0);
    expect(chatState.digest).toBeNull();

    handlers().onSnapshot?.([], "32", true);
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-new-batch"));
    expect(snapshotCalls).toBe(1);
    expect(chatState.digest?.members).toEqual(["x1", "x2"]);
    expect(chatState.digest?.waiting).toBe(2);
  });

  for (const modern of [false, true]) {
    it(`defers a cold-start away trigger until the first projection binds its batch (${modern ? "modern" : "legacy"})`, async () => {
      const start = new Date("2026-01-01T09:00:00Z").getTime();
      vi.setSystemTime(start);
      localStorage.setItem("neha.attention.lastActive.v1:u1", String(start - 16 * 60_000));
      let items = modern
        ? [
            questionItemForTest("q1", "First question", "c1"),
            questionItemForTest("q2", "Second question", "c1"),
          ]
        : [
            legacyQuestionForTest("q1", "First question"),
            legacyQuestionForTest("q2", "Second question"),
          ];
      let attentionCalls = 0;
      let releaseAttention!: (result: AttentionListResult) => void;
      let releaseSnapshot!: (value: unknown) => void;
      let snapshotCalls = 0;
      let frozen = true;
      const command = vi.fn(async (name: string) => {
        if (name === "notification_list") return { mutes: [] };
        if (name === "attention_list") {
          attentionCalls += 1;
          if (attentionCalls === 1) {
            return new Promise<AttentionListResult>((resolve) => {
              releaseAttention = resolve;
            });
          }
          return modern
            ? ({ items, waiting_requests: 2 } satisfies AttentionListResult)
            : ({ items } satisfies AttentionListResult);
        }
        if (name === "digest_snapshot") {
          snapshotCalls += 1;
          if (frozen) {
            frozen = false;
            return new Promise((resolve) => {
              releaseSnapshot = resolve;
            });
          }
          return {
            waiting: 2,
            unread_outcomes: 0,
            backlog: 2,
            summary: "Fresh.",
            summary_source: "fallback",
            fingerprint: "fresh-x",
            computer_updates: [],
          };
        }
        const base = baseCommands(name);
        if (base !== undefined) return base;
        if (name === "chat_list") return [chat];
        if (name === "group_list") return [];
        throw new Error(`unexpected command ${name}`);
      });
      try {
        const { value, chatState, handlers } = runtimeWith(command);
        const following = value.startFollowing();
        await settle(() => expect(handlers().onSnapshot).toBeTypeOf("function"));
        handlers().onSnapshot?.([], "1", false);
        await settle(() => expect(attentionCalls).toBe(1));
        // The cold-start away trigger waits for the first projection instead
        // of reading a snapshot with no bound members.
        expect(snapshotCalls).toBe(0);
        expect(chatState.digest).toBeNull();
        releaseAttention(modern ? { items, waiting_requests: 2 } : { items });
        await settle(() => expect(chatState.attentionLoaded).toBe(true));
        await settle(() => expect(value.digestWaiting()).toBe(2));
        await settle(() => expect(snapshotCalls).toBe(1));

        // The batch is fully replaced before the frozen first answer lands.
        items = modern
          ? [
              questionItemForTest("x1", "Replacement one", "c1"),
              questionItemForTest("x2", "Replacement two", "c1"),
            ]
          : [
              legacyQuestionForTest("x1", "Replacement one"),
              legacyQuestionForTest("x2", "Replacement two"),
            ];
        value.handleRecordEvent(summonDismissedEvent("5"));
        await settle(() =>
          expect(Object.keys(chatState.attention.questions).sort()).toEqual(["x1", "x2"]),
        );
        await settle(() => expect(value.digestWaitingUnknown()).toBe(0));
        releaseSnapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Frozen.",
          summary_source: "fallback",
          fingerprint: "frozen-A",
          computer_updates: [],
        });
        await Promise.resolve();
        await Promise.resolve();
        flush();
        expect(chatState.digest).toBeNull();
        expect(snapshotCalls).toBe(1);

        // A fresh legitimate trigger opens the replacement batch.
        await value.digestRefresh("away");
        await settle(() => expect(chatState.digest?.fingerprint).toBe("fresh-x"));
        expect(chatState.digest?.members).toEqual(["x1", "x2"]);
        expect(snapshotCalls).toBe(2);
        await following;
      } finally {
        localStorage.removeItem("neha.attention.lastActive.v1:u1");
      }
    });
  }

  for (const modern of [false, true]) {
    for (const answerFirst of [true, false]) {
      it(`keeps a same-batch trigger across a resumed generation (${modern ? "modern" : "legacy"}, ${answerFirst ? "answer-first" : "table-first"})`, async () => {
        const items = modern
          ? [
              questionItemForTest("q1", "First question", "c1"),
              questionItemForTest("q2", "Second question", "c1"),
            ]
          : [
              legacyQuestionForTest("q1", "First question"),
              legacyQuestionForTest("q2", "Second question"),
            ];
        let attentionCalls = 0;
        let tableCalls = 0;
        let holdTable = false;
        const tableReleases: ((list: NotificationList) => void)[] = [];
        let releaseSnapshot!: (value: unknown) => void;
        let snapshotCalls = 0;
        let frozen = true;
        const command = vi.fn(async (name: string) => {
          if (name === "notification_list") {
            tableCalls += 1;
            if (holdTable) {
              return new Promise<NotificationList>((resolve) => {
                tableReleases.push(resolve);
              });
            }
            return { mutes: [] };
          }
          if (name === "attention_list") {
            attentionCalls += 1;
            return modern
              ? ({ items, waiting_requests: 2 } satisfies AttentionListResult)
              : ({ items } satisfies AttentionListResult);
          }
          if (name === "digest_snapshot") {
            snapshotCalls += 1;
            if (frozen) {
              frozen = false;
              return new Promise((resolve) => {
                releaseSnapshot = resolve;
              });
            }
            return {
              waiting: 2,
              unread_outcomes: 0,
              backlog: 2,
              summary: "Fresh.",
              summary_source: "fallback",
              fingerprint: "fresh-B",
              computer_updates: [],
            };
          }
          const base = baseCommands(name);
          if (base !== undefined) return base;
          if (name === "chat_list") return [chat];
          if (name === "group_list") return [];
          throw new Error(`unexpected command ${name}`);
        });
        const { value, chatState, handlers } = runtimeWith(command);
        const following = value.startFollowing();
        await following;
        handlers().onSnapshot?.([], "1", false);
        await settle(() => expect(chatState.attentionLoaded).toBe(true));
        await settle(() => expect(value.digestWaiting()).toBe(2));
        const opening = value.digestRefresh("away");
        await settle(() => expect(snapshotCalls).toBe(1));

        // A resumed page invalidates the mute table and applies a new
        // generation with the same two members while the table is held.
        holdTable = true;
        handlers().onSnapshot?.([], "32", true);
        await settle(() => expect(attentionCalls).toBe(2));
        await settle(() => expect(chatState.attentionGeneration).toBeGreaterThanOrEqual(2));
        await settle(() => expect(tableCalls).toBe(2));

        if (!answerFirst) {
          tableReleases.shift()?.({ mutes: [] });
          await settle(() => expect(value.digestWaitingUnknown()).toBe(0));
        }
        releaseSnapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Frozen.",
          summary_source: "fallback",
          fingerprint: "frozen-A",
          computer_updates: [],
        });
        await opening;
        await flush();
        if (!modern && answerFirst) {
          // The stale generation answer is not committed, but the original
          // trigger stays parked with its original members.
          expect(chatState.digest).toBeNull();
          expect(snapshotCalls).toBe(1);
          tableReleases.shift()?.({ mutes: [] });
          await settle(() => expect(value.digestWaitingUnknown()).toBe(0));
          await settle(() => expect(chatState.digest?.fingerprint).toBe("fresh-B"));
          expect(chatState.digest?.members).toEqual(["q1", "q2"]);
          expect(snapshotCalls).toBe(2);
        } else {
          expect(chatState.digest?.fingerprint).toBe("frozen-A");
          expect(chatState.digest?.members).toEqual(["q1", "q2"]);
          expect(snapshotCalls).toBe(1);
          tableReleases.shift()?.({ mutes: [] });
        }
        await following;
      });
    }
  }

  it("opens the new batch after retiring a shown card across an away return", async () => {
    const start = new Date("2026-01-01T09:00:00Z").getTime();
    vi.setSystemTime(start);
    localStorage.removeItem("neha.attention.lastActive.v1:u1");
    let items = [
      questionItemForTest("q1", "First question", "c1"),
      questionItemForTest("q2", "Second question", "c1"),
    ];
    let snapshotCalls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") return { mutes: [] };
      if (name === "digest_snapshot") {
        snapshotCalls += 1;
        return {
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          summary: "Two waits.",
          summary_source: "fallback",
          fingerprint: snapshotCalls === 1 ? "fp-old" : "fp-new-batch",
          computer_updates: [],
        };
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "attention_list") {
        return { items, waiting_requests: 2 } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers, connection } = runtimeWith(command);
    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    await settle(() => expect(value.digestWaiting()).toBe(2));
    await value.digestRefresh("away");
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-old"));
    value.digestReportShown("fp-old");
    flush();
    expect(value.digestShownFingerprint()).toBe("fp-old");

    flush(() => window.dispatchEvent(new Event("blur")));
    vi.setSystemTime(start + 16 * 60_000);
    connection(false);
    items = [
      questionItemForTest("x1", "Replacement one", "c1"),
      questionItemForTest("x2", "Replacement two", "c1"),
    ];
    flush(() => window.dispatchEvent(new Event("focus")));
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(snapshotCalls).toBe(1);
    expect(chatState.digest?.fingerprint).toBe("fp-old");

    connection(true);
    await settle(() => expect(chatState.attentionLoaded).toBe(true));
    expect(snapshotCalls).toBe(1);
    handlers().onSnapshot?.([], "32", true);
    await settle(() => expect(chatState.digest?.fingerprint).toBe("fp-new-batch"));
    expect(snapshotCalls).toBe(2);
    expect(chatState.digest?.members).toEqual(["x1", "x2"]);
    expect(chatState.digest?.waiting).toBe(2);
    expect(value.digestShownFingerprint()).toBeNull();
    value.digestReportShown("fp-new-batch");
    flush();
    expect(value.digestShownFingerprint()).toBe("fp-new-batch");
  });

  for (const deliverBefore of [true, false]) {
    it(`waits for a fresh projection before committing an unshown first-open read across a disconnect (${deliverBefore ? "answer-first" : "projection-first"})`, async () => {
      localStorage.removeItem("neha.attention.lastActive.v1:u1");
      let items = [
        questionItemForTest("q1", "First question", "c1"),
        questionItemForTest("q2", "Second question", "c1"),
      ];
      let attentionCalls = 0;
      let holdAttention = false;
      const attentionReleases: ((result: AttentionListResult) => void)[] = [];
      let snapshotCalls = 0;
      let frozen = true;
      let releaseSnapshot!: (value: unknown) => void;
      const command = vi.fn(async (name: string) => {
        if (name === "notification_list") return { mutes: [] };
        if (name === "attention_list") {
          attentionCalls += 1;
          if (holdAttention) {
            return new Promise<AttentionListResult>((resolve) => {
              attentionReleases.push(resolve);
            });
          }
          return { items, waiting_requests: 2 } satisfies AttentionListResult;
        }
        if (name === "digest_snapshot") {
          snapshotCalls += 1;
          if (frozen) {
            frozen = false;
            return new Promise((resolve) => {
              releaseSnapshot = resolve;
            });
          }
          return {
            waiting: 2,
            unread_outcomes: 0,
            backlog: 2,
            summary: "Fresh.",
            summary_source: "fallback",
            fingerprint: "fresh-batch",
            computer_updates: [],
          };
        }
        const base = baseCommands(name);
        if (base !== undefined) return base;
        if (name === "chat_list") return [chat];
        if (name === "group_list") return [];
        throw new Error(`unexpected command ${name}`);
      });
      const { value, chatState, handlers, connection } = runtimeWith(command);
      await value.startFollowing();
      handlers().onSnapshot?.([], "1", false);
      await settle(() => expect(chatState.attentionLoaded).toBe(true));
      await settle(() => expect(value.digestWaiting()).toBe(2));
      const opening = value.digestRefresh("away");
      await settle(() => expect(snapshotCalls).toBe(1));

      // A brief disconnect marks the projection stale; the service now holds
      // a different batch.
      connection(false);
      items = [
        questionItemForTest("x1", "Replacement one", "c1"),
        questionItemForTest("x2", "Replacement two", "c1"),
      ];
      connection(true);
      holdAttention = true;
      handlers().onSnapshot?.([], "32", true);
      await settle(() => expect(attentionCalls).toBe(2));

      if (!deliverBefore) {
        attentionReleases.shift()?.({ items, waiting_requests: 2 });
        await settle(() =>
          expect(Object.keys(chatState.attention.questions).sort()).toEqual(["x1", "x2"]),
        );
        await settle(() => expect(chatState.attentionGeneration).toBeGreaterThanOrEqual(2));
      }
      releaseSnapshot({
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        summary: "Frozen.",
        summary_source: "fallback",
        fingerprint: "frozen-A",
        computer_updates: [],
      });
      await opening;
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(chatState.digest).toBeNull();
      expect(value.digestShownFingerprint()).toBeNull();
      expect(snapshotCalls).toBe(1);

      if (deliverBefore) {
        attentionReleases.shift()?.({ items, waiting_requests: 2 });
        await settle(() =>
          expect(Object.keys(chatState.attention.questions).sort()).toEqual(["x1", "x2"]),
        );
        await settle(() => expect(chatState.attentionGeneration).toBeGreaterThanOrEqual(2));
        await Promise.resolve();
        await Promise.resolve();
        flush();
      }
      expect(chatState.digest).toBeNull();
      expect(snapshotCalls).toBe(1);
    });
  }
});

const bot = {
  id: "b1",
  owner: "u1",
  name: "Bot",
  access: { kind: "owner_only" },
  computer: "comp1",
  chat: "c1",
  response_mode: "all",
} as unknown as Bot;
const computer = { id: "comp1" } as unknown as Computer;

/// The acting User's takeover request in Chat c1.
function chatTakeoverItem(): AttentionItem {
  return {
    kind: "control_request",
    conversation: "c1",
    conversation_kind: "chat",
    bot: "b1",
    run: "r9",
    id: "t9",
    created_at: "2026-01-01T00:00:04.000Z",
    waiting_on: "u1",
    summary: "Sign in",
    wait: { reason: "control_request", text: "Sign in", answer: null, request: "t9" },
  };
}

/// This User's direct (L1) bounded Group Approval: the Space lists it in
/// attention_list because it waits directly on this reader.
function boundedGroupApprovalItem(): AttentionItem {
  return {
    kind: "approval",
    conversation: "g1",
    conversation_kind: "group",
    bot: "b2",
    run: "gr1",
    id: "a4",
    created_at: "2026-01-01T00:00:05.000Z",
    waiting_on: "u1",
    summary: "run pwd",
    approval: {
      approval: "a4",
      conversation: "g1",
      bot: "b2",
      tool: "shell",
      summary: "run pwd",
      reason: "rule",
      cautions: [],
      waiting_on: "u1",
      decided: null,
      can_answer: true,
      direct: true,
    },
  } as unknown as AttentionItem;
}

/// The acting User's own Chat Question as the Space's attention list names it.
function chatQuestionItem(): AttentionItem {
  return chatQuestionItemFor("q1", "r1", "m1");
}

function chatQuestionItemFor(id: string, run: string, message: string): AttentionItem {
  return {
    kind: "question",
    conversation: "c1",
    conversation_kind: "chat",
    bot: "b1",
    run,
    id,
    created_at: "2026-01-01T00:00:00.000Z",
    waiting_on: "u1",
    summary: "Which environment?",
    question: {
      question: id,
      message,
      run,
      chat: "c1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "call-0",
      input: { text: "Which environment?" },
      decision: null,
      answer: null,
      expired: false,
      closed: false,
      expires_at: null,
      seq: "3",
    },
  };
}

/// One other member's Group Question as the Space's attention list names it.
function groupQuestionItem(): AttentionItem {
  return {
    kind: "question",
    conversation: "g1",
    conversation_kind: "group",
    bot: "b2",
    run: "r9",
    id: "q9",
    created_at: "2026-01-01T00:00:02.000Z",
    waiting_on: "u2",
    summary: "Which channel?",
    question: {
      question: "q9",
      message: "m9",
      run: "r9",
      chat: "g1",
      bot: "b2",
      acting: "u2",
      step: 1,
      index: 0,
      call: "call-0",
      input: { text: "Which channel?" },
      decision: null,
      answer: null,
      expired: false,
      closed: false,
      expires_at: null,
      seq: "10",
    },
  };
}

function groupCredentialItem(): AttentionItem {
  return {
    kind: "credential",
    conversation: "g1",
    conversation_kind: "group",
    bot: "b2",
    run: "r9",
    id: "v9",
    created_at: "2026-01-01T00:00:03.000Z",
    waiting_on: "u2",
    summary: "Deploy key",
    request: {
      request: "v9",
      run: "r9",
      chat: "g1",
      bot: "b2",
      kind: "secret",
      name: "deploy",
      label: "Deploy key",
      purpose: "Push the release",
      saved: false,
      declined: false,
    },
  };
}

function groupControlRequestItem(): AttentionItem {
  return {
    kind: "control_request",
    conversation: "g1",
    conversation_kind: "group",
    bot: "b2",
    run: "r9",
    id: "t9",
    created_at: "2026-01-01T00:00:04.000Z",
    waiting_on: "u2",
    summary: "Sign in",
    wait: { reason: "control_request", text: "Sign in", answer: null, request: "t9" },
  };
}
