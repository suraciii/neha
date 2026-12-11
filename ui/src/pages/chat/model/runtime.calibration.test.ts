import { createRoot, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Approval,
  AttentionItem,
  AttentionListResult,
  Chat,
  Commands,
  Group,
  QuestionView,
  RecordEvent,
  SubscriptionHandlers,
} from "@/shared/api";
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

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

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

/// Builds one runtime over a fake command surface.
function runtimeWith(command: ReturnType<typeof vi.fn>) {
  let handlers = {} as SubscriptionHandlers;
  const commands = {
    command,
    subscribe: vi.fn(async (value: SubscriptionHandlers) => {
      handlers = value;
    }),
    supportsStandingWork: () => true,
  } as unknown as Commands;
  const [chatState, setChatState] = createStore(emptyChatState());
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
      setView: vi.fn(),
      settingsOpen: () => false,
      searchOpen: () => false,
      updateChat: vi.fn(),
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
  return { value, chatState, setChatState, handlers: () => handlers };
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
    await vi.waitFor(() => {
      expect(command).toHaveBeenCalledWith("attention_list");
    });
    // Yield past every microtask the deferred read's answer releases.
    await new Promise((resolve) => setImmediate(resolve));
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
    await vi.waitFor(() => {
      expect(value.attentionEntries().map((entry) => entry.kind)).toEqual(["approval", "question"]);
    });
    // No Conversation was read: both entries come from the one list, and the
    // waiting-Bot count names both Bots.
    expect(value.waitingBots()).toBe(2);
    expect(value.attentionEntries().map((entry) => entry.bot)).toEqual(["b2", "b1"]);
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
    const { value, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await vi.waitFor(() => expect(seen).toBe(1));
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
    await vi.waitFor(
      () => {
        const entry = value.attentionEntries().find((known) => known.kind === "question");
        expect(entry?.question.question).toBe("q9");
        expect(entry?.question.answerable).toBe(true);
      },
      { timeout: 3000 },
    );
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
    await vi.waitFor(() => expect(seen).toBe(1));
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
    await vi.waitFor(() => expect(seen).toBeGreaterThanOrEqual(2));
    expect(chatState.questions.q9?.answerable).not.toBe(true);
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
          items: listed ? [groupQuestionItem(), groupCredentialItem(), groupTakeoverItem()] : [],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    const { value, chatState, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await vi.waitFor(() => expect(value.attentionEntries()).toHaveLength(3));
    expect(chatState.questions.q9).toBeDefined();
    expect(chatState.requests.v9).toBeDefined();
    expect(chatState.waits.r9).toBeDefined();

    // A later authoritative read names none of them: an answer, a decline, or
    // a withdrawn request elsewhere settles them without a local guess.
    listed = false;
    handlers().onSnapshot?.([], "5", false);
    await vi.waitFor(() => expect(value.attentionEntries()).toHaveLength(0));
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
            ? [groupQuestionItem(), groupCredentialItem(), groupTakeoverItem()]
            : [],
        } satisfies AttentionListResult;
      }
      throw new Error(`unexpected command ${name}`);
    });
    let groupsPresent = true;
    const { value, chatState, handlers } = runtimeWith(command);

    await value.startFollowing();
    handlers().onSnapshot?.([], "1", false);
    await vi.waitFor(() => expect(value.attentionEntries()).toHaveLength(3));

    // The Group is removed (leave, deletion, or the last access grant): its
    // Questions, credential requests, and screen waits stop counting at once,
    // before any read.
    groupsPresent = false;
    value.handleRecordEvent(
      event("neha.group.deleted", { group: "g1", was_public: false, members: ["u1"] }, "11"),
    );
    await vi.waitFor(() => expect(value.attentionEntries()).toHaveLength(0));
    expect(chatState.questions.q9).toBeUndefined();
    expect(chatState.requests.v9).toBeUndefined();
    expect(chatState.waits.r9).toBeUndefined();
  });
});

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

function groupTakeoverItem(): AttentionItem {
  return {
    kind: "takeover",
    conversation: "g1",
    conversation_kind: "group",
    bot: "b2",
    run: "r9",
    id: "t9",
    created_at: "2026-01-01T00:00:04.000Z",
    waiting_on: "u2",
    summary: "Sign in",
    wait: { reason: "takeover", text: "Sign in", answer: null, request: "t9" },
  };
}
