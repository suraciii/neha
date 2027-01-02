import { createMemo, createRoot, createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type {
  Account,
  Approval,
  AttentionEntry,
  AttentionItem,
  Author,
  BoardView,
  Bot,
  Chat,
  Group,
  Message,
  NotificationScope,
  PlanEntry,
  QuestionView,
  RunActivity,
  VaultRequest,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type {
  AttentionMuteFact,
  AttentionMuteLookup,
  AttentionMuteState,
} from "@/shared/lib/domain";
import { botUsageOf } from "@/test/builders";
import { createRunRegistry } from "./runRegistry";
import {
  createChatSelectors,
  type FollowedRun,
  historyRun,
  isUnfinished,
  newestRequestRun,
  ownGroupRun,
  queuedCancelTarget,
  stopTargetRun,
} from "./selectors";
import { type ChatState, emptyChatState } from "./store";

const at = "2026-01-01T00:00:00.000Z";

afterEach(() => {
  flush(() => setLocale("en-US"));
});

function chat(id: string, overrides: Partial<Chat> = {}): Chat {
  return {
    id,
    owner: "u1",
    bot: `b-${id}`,
    status: "idle",
    active_run: null,
    plan: null,
    ...overrides,
  };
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
  };
}

function bot(id: string, name: string): Bot {
  return {
    id,
    owner: "u1",
    access: { kind: "owner_only" },
    manage_bots: false,
    name,
    computer: "c1",
    chat: "h1",
    created: at,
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
}

function activity(run: string): RunActivity {
  return { run, step: 1, actions: [], plan: [], files: [], error: null, usage: null };
}

function message(id: string, author: Author, run: string | null, runs: string[] = []): Message {
  return {
    id,
    chat: "h1",
    author,
    acting: null,
    text: id,
    file: null,
    at,
    seq: id,
    run,
    runs,
    mentions: [],
    all_bots: false,
  };
}

function approval(id: string, overrides: Partial<Approval> = {}): Approval {
  return {
    approval: id,
    run: `r-${id}`,
    bot: "b1",
    chat: "h1",
    action: `act-${id}`,
    step: 1,
    tool: "shell",
    summary: id,
    reason: "rule",
    rule: null,
    ...overrides,
  };
}

function question(id: string, overrides: Partial<QuestionView> = {}): QuestionView {
  return {
    question: id,
    message: `m-${id}`,
    run: `r-${id}`,
    chat: "h1",
    bot: "b1",
    acting: "u1",
    step: 1,
    index: 0,
    call: "",
    input: { text: id },
    decision: null,
    answer: null,
    expired: false,
    closed: false,
    expires_at: null,
    seq: id,
    ...overrides,
  };
}

function request(id: string, overrides: Partial<VaultRequest> = {}): VaultRequest {
  return {
    request: id,
    run: `r-${id}`,
    chat: "h1",
    bot: "b1",
    kind: "secret",
    name: id,
    label: id,
    purpose: id,
    saved: false,
    declined: false,
    ...overrides,
  };
}

function inRoot<T>(create: () => T, run: (value: T) => void) {
  let dispose = () => {};
  const value = createRoot((end) => {
    dispose = end;
    return create();
  });
  try {
    run(value);
  } finally {
    dispose();
  }
}

function setup(
  overrides: Partial<ChatState> = {},
  runsByChat: Record<string, string> = {},
  runBots: Record<string, string> = {},
  muted?: AttentionMuteLookup,
  boards: readonly BoardView[] = [],
  muteCurrent?: (scope: NotificationScope) => boolean,
  facts?: {
    muteFact?: (scope: NotificationScope) => AttentionMuteFact;
    muteAtProjection?: (scope: NotificationScope) => AttentionMuteState;
  },
) {
  const [chatState, setChatState] = createStore<ChatState>({ ...emptyChatState(), ...overrides });
  const [account] = createSignal<Account | null>({
    id: "u1",
    display_name: "User",
    is_admin: false,
    role: "member",
  });
  let followed: FollowedRun | null = null;
  const setFollowed = (next: FollowedRun | null) => {
    followed = next;
  };
  const [plans, setPlans] = createSignal<Record<string, PlanEntry[]>>({});
  const [liveActivity, setActivity] = createSignal<RunActivity | null>(null);
  const [groupActivities, setGroupActivities] = createSignal<Record<string, RunActivity>>({});
  const runChats = new Map<string, string>();
  for (const [run, chat] of Object.entries(runsByChat)) runChats.set(run, chat);
  const activeConversation = () => chatState.activeGroup ?? chatState.activeChat;
  const selectors = createChatSelectors({
    account,
    activeConversation,
    activeId: () => activeConversation()?.id ?? null,
    activity: liveActivity,
    chatState,
    followed: () => followed,
    groupActivities,
    isSubagentRun: () => false,
    plans,
    runChatOf: (run) => runChats.get(run),
    runBotOf: (run) => runBots[run] ?? null,
    workingPredecessor: () => null,
    muted,
    muteCurrent,
    muteFact: facts?.muteFact,
    muteAtProjection: facts?.muteAtProjection,
    boards: () => boards,
  });
  return {
    selectors,
    setActivity,
    setChatState,
    setFollowed,
    setGroupActivities,
    setPlans,
    runChats,
  };
}

function attentionId(entry: AttentionEntry): string {
  if (entry.kind === "approval") return entry.approval.approval;
  if (entry.kind === "question") return entry.question.question;
  if (entry.kind === "credential") return entry.request.request;
  return entry.wait.request ?? entry.run;
}

describe("chat selectors", () => {
  it("projects live Run state before snapshots and keeps plan counts in step", () => {
    inRoot(
      () => {
        const listed = chat("h1", {
          status: "failed",
          active_run: "r2",
          plan: { done: 1, total: 3 },
        });
        const listedGroup = group("g1", {
          status: "waiting",
          active_runs: [{ run: "gr1", bot: "bg1", status: "running", plan: { done: 2, total: 5 } }],
        });
        return setup({
          chats: [listed, chat("h2", { status: "failed" })],
          activeChat: { ...listed, status: "idle" },
          groups: [listedGroup],
          activeGroup: { ...listedGroup, status: "working" },
          runs: {
            h1: { active: { r1: "waiting", r2: "running" }, last: "failed" },
            h2: { active: {}, last: "stopped" },
          },
        });
      },
      ({ selectors, setChatState, setPlans }) => {
        expect(selectors.chatStates()).toEqual({ h1: "waiting", h2: "idle" });
        expect(selectors.groupStates()).toEqual({ g1: "working" });
        expect(selectors.groupProgress()).toEqual({ g1: { done: 2, total: 5 } });
        expect(selectors.chatProgress()).toEqual({ h1: { done: 1, total: 3 } });

        setPlans({
          r2: [
            { title: "one", state: "done" },
            { title: "two", state: "pending" },
          ],
        });
        flush();
        expect(selectors.chatProgress()).toEqual({ h1: { done: 1, total: 2 } });

        // A recorded empty plan clears the cold answer's count.
        setPlans({ r2: [] });
        flush();
        expect(selectors.chatProgress()).toEqual({});

        setChatState((draft) => {
          draft.runs.h1 = { active: { r1: "running" }, last: "failed" };
        });
        flush();
        expect(selectors.chatProgress()).toEqual({});
      },
    );
  });

  it("tracks the followed Run's activity and the controls it enables", () => {
    inRoot(
      () => {
        const current = chat("h1", { status: "working", active_run: "r1" });
        const context = setup({
          activeChat: current,
          runs: { h1: { active: { r1: "queued" }, last: null } },
        });
        const shown = createMemo(() => ({
          activity: context.selectors.shownActivity()?.run ?? null,
          canStop: context.selectors.canStop(),
          step: context.selectors.followedStep(),
        }));
        return { ...context, shown };
      },
      ({ selectors, shown, setActivity, setChatState, setFollowed, setGroupActivities }) => {
        setFollowed({ run: "r1", step: "queued" });
        setActivity(activity("r1"));
        flush();

        expect(shown()).toEqual({ activity: null, canStop: true, step: "queued" });
        expect(selectors.shownActivities()).toEqual([]);

        setChatState((draft) => {
          draft.runs.h1 = { active: { r1: "running" }, last: "failed" };
        });
        flush();
        expect(shown()).toEqual({ activity: "r1", canStop: true, step: "running" });
        expect(selectors.shownActivities().map((entry) => entry.run)).toEqual(["r1"]);
        expect(selectors.busyChat()).toBe(true);

        const wait = {
          reason: "control_request",
          text: "Please look",
          request: "takeover-1",
        } as const;
        setChatState((draft) => {
          draft.runs.h1 = { active: { r1: "waiting" }, last: "failed" };
          draft.waits.r1 = wait;
        });
        setFollowed({ run: "r1", step: "waiting" });
        flush();
        expect(shown()).toEqual({ activity: null, canStop: true, step: "waiting" });
        expect(selectors.chatStatus()).toBe("waiting");
        expect(selectors.waitingRunOf()).toBe("r1");
        expect(selectors.waitingOf()).toEqual(wait);

        setChatState((draft) => {
          draft.activeChat = null;
        });
        setFollowed(null);
        setActivity(null);
        flush();
        expect(selectors.chatStatus()).toBe("idle");
        expect(selectors.busyChat()).toBe(false);
        expect(selectors.canStop()).toBe(false);

        setChatState((draft) => {
          draft.activeGroup = group("g1");
        });
        setGroupActivities({ r1: activity("r1"), r2: activity("r2") });
        flush();
        expect(selectors.shownActivities().map((entry) => entry.run)).toEqual(["r1", "r2"]);
      },
    );
  });

  it("separates the main Stop target from the queued cancel target", () => {
    inRoot(
      () =>
        setup({
          activeChat: chat("h1", { status: "working", active_run: "q1" }),
          runs: { h1: { active: { q1: "queued" }, last: null } },
        }),
      ({ selectors, setFollowed }) => {
        setFollowed({ run: "q1", step: "queued" });
        flush();
        expect(selectors.canStop()).toBe(true);
        expect(selectors.queuedCancelTarget()).toBe("q1");
      },
    );
    const runs: ChatState["runs"] = {
      h1: { active: { pred: "running", q1: "queued" }, last: null },
    };
    const followed = { run: "q1", step: "queued" as const };
    const base = {
      chatId: "h1",
      activeChat: chat("h1"),
      activeGroup: null,
      runs,
      followed,
      isSubagentRun: () => false,
    };
    expect(stopTargetRun({ ...base, workingPredecessor: "pred" })).toBe("pred");
    expect(queuedCancelTarget({ chatId: "h1", runs, followed })).toBe("q1");
    expect(stopTargetRun({ ...base, workingPredecessor: null })).toBe("q1");
    // With no working or waiting Run left, the newest remaining queued main
    // Run is the stop target; a queued Subagent is never one.
    const queuedOnly: ChatState["runs"] = {
      h1: { active: { q1: "queued", q2: "queued" }, last: null },
    };
    expect(
      stopTargetRun({
        ...base,
        followed: null,
        runs: queuedOnly,
        workingPredecessor: null,
      }),
    ).toBe("q2");
    expect(
      stopTargetRun({
        ...base,
        followed: null,
        runs: queuedOnly,
        isSubagentRun: (run) => run === "q1",
        workingPredecessor: null,
      }),
    ).toBe("q2");
    expect(
      queuedCancelTarget({
        chatId: "h1",
        runs,
        followed: { run: "pred", step: "running" },
      }),
    ).toBeNull();
  });

  it("lists each waiting request once and counts waiting Bots once", () => {
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1", { bot: "b1" }), chat("h2", { bot: "b2" })],
            groups: [group("g1")],
            bots: [bot("b1", "One"), bot("b2", "Two")],
            questions: {
              q1: question("q1"),
              q2: question("q2", { acting: "u2" }),
              q3: question("q3", { closed: true }),
              // Another member's Group Question is L2 even when a stale
              // attention table still names it.
              q4: question("q4", { chat: "g1", acting: "u2", direct: false }),
              q5: question("q5", { chat: "g1", acting: "u2" }),
            },
            pending: {
              a1: approval("a1"),
              a2: approval("a2", { chat: "h2", bot: "b2" }),
              a3: approval("a3", { chat: "missing", bot: "b3" }),
            },
            groupApprovals: {
              g1: [
                {
                  ...approval("a4", { chat: "g1", bot: "b1" }),
                  conversation: "g1",
                  waiting_on: "u2",
                  can_answer: true,
                  direct: false,
                },
              ],
            },
            requests: {
              v1: request("v1"),
              v2: request("v2", { chat: "h2", bot: "b2", saved: true }),
            },
            waits: {
              "r-takeover": {
                reason: "control_request",
                text: "Look",
                request: "t1",
                answer: null,
              },
              "r-control": { reason: "control" },
              "r-declined": { reason: "control_request", request: "t2", answer: "not_now" },
            },
            // The Space's attention list names every id that may count. A
            // projection with no identity here never contributes.
            attention: {
              questions: { q1: "h1", q4: "g1" },
              approvals: { a1: "h1", a2: "h2", a3: "missing", a4: "g1" },
              requests: { v1: "h1" },
              takeovers: { "r-takeover": "h1" },
            },
          },
          { "r-takeover": "h1" },
        ),
      ({ selectors }) => {
        const entries = selectors.attentionEntries();
        expect(entries.map(attentionId)).toEqual(["a1", "a2", "a3", "q1", "t1", "v1"]);
        expect(entries.map((entry) => entry.kind)).toEqual([
          "approval",
          "approval",
          "approval",
          "question",
          "control_request",
          "credential",
        ]);
        expect(entries.map((entry) => entry.botName)).toEqual([
          "One",
          "Two",
          "Bot",
          "One",
          "One",
          "One",
        ]);
        // A Chat Conversation and a Group both place their entries; the
        // unplaceable approval keeps a null Conversation but its Bot still
        // waits.
        expect(entries.map((entry) => entry.conversation?.id ?? null)).toEqual([
          "h1",
          "h2",
          null,
          "h1",
          "h1",
          "h1",
        ]);
        // L2 entries stay out of the global identity while their Bots still
        // appear from the L1 waits.
        expect(selectors.waitingBots()).toBe(3);
      },
    );
  });

  it("counts unmuted T1 request items across hard waits, summons, and task requests", () => {
    const [muted, setMuted] = createSignal<ReadonlySet<string>>(new Set());
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1")],
            groups: [group("g1")],
            pending: {
              a1: approval("a1", { chat: "h1", bot: "b1" }),
              a2: approval("a2", { chat: "g1", bot: "b1" }),
            },
            requests: { v1: request("v1") },
            attention: {
              questions: {},
              approvals: { a1: "h1", a2: "g1" },
              requests: { v1: "h1" },
              takeovers: {},
            },
            attentionSummons: [
              {
                summon: "s1",
                message: "m1",
                conversation: "g1",
                conversation_kind: "group",
                bot: "b1",
                run: "r1",
                kind: "decision",
                reason: "Pick one",
                users: [],
                tasks: [],
                waiting_on: "u1",
                created_at: at,
                seq: "1",
              },
            ],
            attentionTaskRequests: [
              {
                task: "t1",
                board: "bd1",
                conversation_kind: "board",
                board_name: "Launch",
                thread: "th1",
                kind: "blocked",
                state: "blocked",
                bot: "b1",
                waiting_on: "u1",
                created_at: at,
                seq: "2",
              },
            ],
          },
          {},
          {},
          (scope) => {
            const current = muted();
            const key =
              scope.kind === "space"
                ? "space"
                : scope.kind === "group"
                  ? `group:${scope.group}`
                  : scope.kind === "board"
                    ? `board:${scope.board}`
                    : `bot:${scope.bot}`;
            return current.has(key) ? "muted" : "unmuted";
          },
        ),
      ({ selectors }) => {
        expect(selectors.waitingRequests()).toBe(5);
        expect(selectors.waitingBots()).toBe(1);
        setMuted(new Set(["group:g1"]));
        flush();
        expect(selectors.waitingRequests()).toBe(3);
        setMuted(new Set(["group:g1", "board:bd1"]));
        flush();
        expect(selectors.waitingRequests()).toBe(2);
        setMuted(new Set(["space"]));
        flush();
        expect(selectors.waitingRequests()).toBe(0);
      },
    );
  });

  it("builds digest previews from safe fields only and never from an approval detail", () => {
    inRoot(
      () =>
        setup({
          chats: [chat("h1")],
          pending: {
            a1: approval("a1", {
              tool: "shell",
              summary: "shell: printf 42",
              chat: "h1",
              bot: "b1",
            }),
          },
          questions: {
            q1: question("q1", {
              input: { text: "Which environment?", options: ["Staging", "Production"] },
            }),
            q2: question("q2", { input: { text: "" } }),
          },
          requests: { v1: request("v1", { label: "Site login" }) },
          waits: {
            "r-control": {
              reason: "control_request",
              text: "Sign in to the bank.",
              request: "req-1",
              answer: null,
            },
          },
          attention: {
            questions: { q1: "h1", q2: "h1" },
            approvals: { a1: "h1" },
            requests: { v1: "h1" },
            takeovers: { "r-control": "h1" },
          },
          attentionWaitingRequests: 5,
        }),
      ({ selectors }) => {
        expect(selectors.digestWaiting()).toBe(5);
        // The cap is min(2, unmuted waiting); the first two attention entries
        // in id order are the shell approval and the first question.
        const previews = selectors.digestWaitingPreviews();
        expect(previews).toEqual(["Shell command", "Which environment?"]);
        expect(previews.join(" ")).not.toContain("printf 42");
        expect(previews.join(" ")).not.toContain("Site login");
        expect(previews.join(" ")).not.toContain("Sign in to the bank");
        flush(() => setLocale("zh-CN"));
        expect(selectors.digestWaitingPreviews()).toEqual(["终端命令", "Which environment?"]);
      },
    );
  });

  it("filters muted requests out of digest previews and falls back to safe labels", () => {
    const [muted, setMuted] = createSignal<ReadonlySet<string>>(new Set(["group:g1"]));
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1")],
            groups: [group("g1")],
            pending: {
              a1: approval("a1", { chat: "h1", bot: "b1" }),
              a2: approval("a2", { chat: "g1", bot: "b1" }),
            },
            questions: {
              "q-empty": question("q-empty", { chat: "h1", input: { text: "" } }),
            },
            attention: {
              questions: { "q-empty": "h1" },
              approvals: { a1: "h1", a2: "g1" },
              requests: {},
              takeovers: {},
            },
            attentionSummons: [
              {
                summon: "s1",
                message: "m1",
                conversation: "g1",
                conversation_kind: "group",
                bot: "b1",
                run: "r1",
                kind: "decision",
                reason: "",
                users: [],
                tasks: [],
                waiting_on: "u1",
                created_at: at,
                seq: "1",
              },
            ],
            attentionTaskRequests: [
              {
                task: "t1",
                board: "bd1",
                conversation_kind: "board",
                board_name: "Launch Board",
                thread: "th1",
                title: "",
                kind: "blocked",
                state: "blocked",
                bot: "b1",
                waiting_on: "u1",
                created_at: at,
                seq: "2",
              },
            ],
          },
          {},
          {},
          (scope) => {
            const current = muted();
            const key =
              scope.kind === "space"
                ? "space"
                : scope.kind === "group"
                  ? `group:${scope.group}`
                  : scope.kind === "board"
                    ? `board:${scope.board}`
                    : `bot:${scope.bot}`;
            return current.has(key) ? "muted" : "unmuted";
          },
        ),
      ({ selectors }) => {
        // a2 and s1 live in the muted Group; a1, q-empty, and t1 remain.
        expect(selectors.digestWaiting()).toBe(3);
        expect(selectors.digestWaitingPreviews()).toEqual(["Shell command", "Bot has a question"]);
        setMuted(new Set(["group:g1", "bot:b1"]));
        flush();
        expect(selectors.digestWaiting()).toBe(0);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
      },
    );
  });

  it("uses the raw attention item scope for digest previews when the Group list is cold", () => {
    const [muted] = createSignal<ReadonlySet<string>>(new Set(["group:g1"]));
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1")],
            questions: {
              q1: question("q1", { chat: "g1", bot: "b1", input: { text: "Muted question" } }),
              q2: question("q2", { chat: "h1", bot: "b1", input: { text: "Live question" } }),
            },
            attention: {
              questions: { q1: "g1", q2: "h1" },
              approvals: {},
              requests: {},
              takeovers: {},
            },
            attentionItems: [
              {
                id: "q1",
                kind: "question",
                conversation: "g1",
                conversation_kind: "group",
                bot: "b1",
                run: "r1",
                created_at: at,
                waiting_on: "u1",
                summary: "Muted question",
              } as AttentionItem,
              {
                id: "q2",
                kind: "question",
                conversation: "h1",
                conversation_kind: "chat",
                bot: "b1",
                run: "r2",
                created_at: at,
                waiting_on: "u1",
                summary: "Live question",
              } as AttentionItem,
            ],
            attentionWaitingRequests: 1,
          },
          {},
          {},
          (scope) => {
            const current = muted();
            const key =
              scope.kind === "space"
                ? "space"
                : scope.kind === "group"
                  ? `group:${scope.group}`
                  : scope.kind === "board"
                    ? `board:${scope.board}`
                    : `bot:${scope.bot}`;
            return current.has(key) ? "muted" : "unmuted";
          },
        ),
      ({ selectors, setChatState }) => {
        // The Group list has not answered (or its read failed): the raw item
        // still names the Group, so the muted Group's preview stays hidden and
        // the unmuted Chat's preview remains.
        expect(selectors.digestWaiting()).toBe(1);
        expect(selectors.digestWaitingPreviews()).toEqual(["Live question"]);

        // Once the Group list recovers, the same preview and count remain.
        flush(() =>
          setChatState((draft) => {
            draft.groups = [group("g1")];
          }),
        );
        expect(selectors.digestWaiting()).toBe(1);
        expect(selectors.digestWaitingPreviews()).toEqual(["Live question"]);
      },
    );
  });

  it("uses the raw attention item's conversation and bot over mismatched entry fields", () => {
    const [muted, setMuted] = createSignal<ReadonlySet<string>>(new Set(["group:g1"]));
    const lookup = (scope: Parameters<AttentionMuteLookup>[0]) => {
      const current = muted();
      const key =
        scope.kind === "space"
          ? "space"
          : scope.kind === "group"
            ? `group:${scope.group}`
            : scope.kind === "board"
              ? `board:${scope.board}`
              : `bot:${scope.bot}`;
      return current.has(key) ? "muted" : "unmuted";
    };
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1")],
            groups: [group("g1")],
            questions: {
              q1: question("q1", { chat: "h1", bot: "b1", input: { text: "Raw scope" } }),
            },
            attention: {
              questions: { q1: "h1" },
              approvals: {},
              requests: {},
              takeovers: {},
            },
            attentionItems: [
              {
                id: "q1",
                kind: "question",
                conversation: "g1",
                conversation_kind: "group",
                bot: "b2",
                run: "r1",
                created_at: at,
                waiting_on: "u1",
                summary: "Raw scope",
              } as AttentionItem,
            ],
          },
          {},
          {},
          lookup,
        ),
      ({ selectors }) => {
        // The raw item names Group g1 while the entry says Chat h1; the raw
        // conversation scope wins, so the Group mute hides it.
        expect(selectors.digestWaiting()).toBe(0);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
        // The raw Bot b2 wins over the entry's b1.
        setMuted(new Set(["bot:b2"]));
        flush();
        expect(selectors.digestWaiting()).toBe(0);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
        setMuted(new Set<string>());
        flush();
        expect(selectors.digestWaiting()).toBe(1);
        expect(selectors.digestWaitingPreviews()).toEqual(["Raw scope"]);
      },
    );
  });

  it("does not count or preview an unconfirmed scope on an older Space without an authoritative count", () => {
    const [muted, setMuted] = createSignal<ReadonlySet<string>>(new Set(["board:unknown"]));
    inRoot(
      () =>
        setup(
          {
            questions: {
              q1: question("q1", { chat: "unknown", input: { text: "Unknown scope" } }),
            },
            attention: {
              questions: { q1: "unknown" },
              approvals: {},
              requests: {},
              takeovers: {},
            },
          },
          {},
          {},
          (scope) => {
            const current = muted();
            const key =
              scope.kind === "space"
                ? "space"
                : scope.kind === "group"
                  ? `group:${scope.group}`
                  : scope.kind === "board"
                    ? `board:${scope.board}`
                    : `bot:${scope.bot}`;
            return current.has(key) ? "muted" : "unmuted";
          },
        ),
      ({ selectors }) => {
        // No raw item, no local list, and no explicit waiting_requests: the
        // container kind is unconfirmed, so the candidate is not a definite
        // wait and stays out of the count and previews rather than guessing
        // that the unknown container is a muted Board.
        expect(selectors.digestWaiting()).toBe(0);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
        setMuted(new Set(["bot:b1"]));
        flush();
        expect(selectors.digestWaiting()).toBe(0);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
      },
    );
  });

  it("uses a fresh explicit count over an old-generation conservative mute", () => {
    const [spaceCurrent, setSpaceCurrent] = createSignal(false);
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1")],
            questions: {
              q1: question("q1", { chat: "h1", input: { text: "Live question" } }),
            },
            attention: {
              questions: { q1: "h1" },
              approvals: {},
              requests: {},
              takeovers: {},
            },
            attentionWaitingRequests: 1,
          },
          {},
          {},
          (scope) => (scope.kind === "space" ? "muted" : "unmuted"),
          [],
          (scope) => (scope.kind === "space" ? spaceCurrent() : true),
        ),
      ({ selectors }) => {
        // The old-generation carry hides content but cannot deny the fresh
        // explicit total.
        expect(selectors.digestWaiting()).toBe(1);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
        setSpaceCurrent(true);
        flush();
        // A current-generation Space mute remains the newest fact.
        expect(selectors.digestWaiting()).toBe(0);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
      },
    );
  });

  it("never subtracts a post-projection mute that was already unknown at projection time", () => {
    const [factRevision, setFactRevision] = createSignal(5);
    const [projected, setProjected] = createSignal<AttentionMuteState>("unknown");
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1")],
            groups: [group("g1")],
            questions: {
              "a-muted": question("a-muted", { chat: "g1", input: { text: "Muted question" } }),
            },
            attention: {
              questions: { "a-muted": "g1" },
              approvals: {},
              requests: {},
              takeovers: {},
            },
            attentionItems: [
              {
                id: "a-muted",
                kind: "question",
                conversation: "g1",
                conversation_kind: "group",
                bot: "b1",
                run: "r1",
                created_at: at,
                waiting_on: "u1",
                summary: "Muted question",
              } as AttentionItem,
            ],
            attentionWaitingRequests: 1,
            attentionProjectionRevision: 4,
          },
          {},
          {},
          (scope) => (scope.kind === "group" && scope.group === "g1" ? "muted" : "unmuted"),
          [],
          () => true,
          {
            muteFact: (scope) =>
              scope.kind === "group" && scope.group === "g1"
                ? { state: "muted", revision: factRevision() }
                : { state: "unmuted", revision: null },
            muteAtProjection: (scope) =>
              scope.kind === "group" && scope.group === "g1" ? projected() : "unmuted",
          },
        ),
      ({ selectors }) => {
        // The late table confirmed g1 muted, but the projection was taken
        // while g1 was still unknown: the Space may already have excluded it,
        // so the explicit count of the other live wait must not be reduced.
        expect(selectors.digestWaiting()).toBe(1);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
        setFactRevision(6);
        flush();
        expect(selectors.digestWaiting()).toBe(1);
        setProjected("muted");
        flush();
        expect(selectors.digestWaiting()).toBe(1);
      },
    );
  });

  it("counts one overlapping Group and Bot mute once per waiting entry", () => {
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1")],
            groups: [group("g1")],
            questions: {
              q1: question("q1", { chat: "g1", bot: "b1", input: { text: "One" } }),
              q2: question("q2", { chat: "g1", bot: "b1", input: { text: "Two" } }),
            },
            attention: {
              questions: { q1: "g1", q2: "g1" },
              approvals: {},
              requests: {},
              takeovers: {},
            },
            attentionWaitingRequests: 3,
            attentionProjectionRevision: 4,
          },
          {},
          {},
          (scope) =>
            (scope.kind === "group" && scope.group === "g1") ||
            (scope.kind === "bot" && scope.bot === "b1")
              ? "muted"
              : "unmuted",
          [],
          () => true,
          {
            muteFact: (scope) =>
              (scope.kind === "group" && scope.group === "g1") ||
              (scope.kind === "bot" && scope.bot === "b1")
                ? { state: "muted", revision: 5 }
                : { state: "unmuted", revision: null },
            muteAtProjection: (scope) =>
              (scope.kind === "group" && scope.group === "g1") ||
              (scope.kind === "bot" && scope.bot === "b1")
                ? "unmuted"
                : "unmuted",
          },
        ),
      ({ selectors }) => {
        // Explicit three waits; two local entries each overlap Group and Bot
        // mutes but each entry explains one count, leaving the third neutral.
        expect(selectors.digestWaiting()).toBe(1);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
      },
    );
  });

  it("exposes unconfirmed candidates separately from the trusted count", () => {
    const [unknown, setUnknown] = createSignal(true);
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1")],
            questions: {
              q1: question("q1", { chat: "h1", input: { text: "One" } }),
              q2: question("q2", { chat: "h1", input: { text: "Two" } }),
            },
            attention: {
              questions: { q1: "h1", q2: "h1" },
              approvals: {},
              requests: {},
              takeovers: {},
            },
          },
          {},
          {},
          () => (unknown() ? "unknown" : "unmuted"),
        ),
      ({ selectors }) => {
        expect(selectors.digestWaiting()).toBe(0);
        expect(selectors.digestWaitingUnknown()).toBe(2);
        setUnknown(false);
        flush();
        expect(selectors.digestWaiting()).toBe(2);
        expect(selectors.digestWaitingUnknown()).toBe(0);
      },
    );
  });

  it("omits previews while the mute table is unconfirmed and restores them once confirmed", () => {
    const [state, setState] = createSignal<"unknown" | "unmuted">("unknown");
    inRoot(
      () =>
        setup(
          {
            chats: [chat("h1")],
            questions: {
              q1: question("q1", { chat: "h1", input: { text: "Live question" } }),
            },
            attention: {
              questions: { q1: "h1" },
              approvals: {},
              requests: {},
              takeovers: {},
            },
            attentionWaitingRequests: 1,
          },
          {},
          {},
          () => state(),
        ),
      ({ selectors }) => {
        // The authoritative count stays visible while no scope is confirmed.
        expect(selectors.digestWaiting()).toBe(1);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
        setState("unmuted");
        flush();
        expect(selectors.digestWaiting()).toBe(1);
        expect(selectors.digestWaitingPreviews()).toEqual(["Live question"]);
      },
    );
  });

  it("uses the local Boards list to confirm a muted Board on an older Space", () => {
    const [boardMuted, setBoardMuted] = createSignal(true);
    const knownBoard = {
      board: "bd1",
      owner: "u1",
      name: "Launch",
      claimants: [],
      tags: [],
      created: at,
      standalone: true,
      members: [],
      archived: false,
    } as BoardView;
    inRoot(
      () =>
        setup(
          {
            questions: {
              q1: question("q1", { chat: "bd1", input: { text: "Board question" } }),
            },
            attention: {
              questions: { q1: "bd1" },
              approvals: {},
              requests: {},
              takeovers: {},
            },
          },
          {},
          {},
          (scope) =>
            scope.kind === "board" && scope.board === "bd1" && boardMuted() ? "muted" : "unmuted",
          [knownBoard],
        ),
      ({ selectors }) => {
        expect(selectors.digestWaiting()).toBe(0);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
        setBoardMuted(false);
        flush();
        expect(selectors.digestWaiting()).toBe(1);
        expect(selectors.digestWaitingPreviews()).toEqual(["Board question"]);
      },
    );
  });

  it("previews summons and task requests without inventing a missing entry", () => {
    inRoot(
      () =>
        setup({
          attentionSummons: [
            {
              summon: "s1",
              message: "m1",
              conversation: "g1",
              conversation_kind: "group",
              bot: "b1",
              run: "r1",
              kind: "decision",
              reason: "Need a decision",
              users: [],
              tasks: [],
              waiting_on: "u1",
              created_at: at,
              seq: "1",
            },
          ],
          attentionTaskRequests: [
            {
              task: "t1",
              board: "bd1",
              conversation_kind: "board",
              board_name: "Launch Board",
              thread: "th1",
              title: "Deploy failed",
              kind: "failed",
              state: "in_progress",
              bot: "b1",
              waiting_on: "u1",
              created_at: at,
              seq: "2",
            },
          ],
        }),
      ({ selectors }) => {
        expect(selectors.digestWaiting()).toBe(2);
        expect(selectors.digestWaitingPreviews()).toEqual(["Need a decision", "Deploy failed"]);
      },
    );
    inRoot(
      () => setup({ attentionWaitingRequests: 4 }),
      ({ selectors }) => {
        // The authoritative count is not padded with fabricated previews.
        expect(selectors.digestWaiting()).toBe(4);
        expect(selectors.digestWaitingPreviews()).toEqual([]);
      },
    );
  });

  it("prefers the User's own wait when a Group has several", () => {
    inRoot(
      () =>
        setup({
          groups: [group("g1")],
          questions: {
            "q-a-other": question("q-a-other", { chat: "g1", acting: "u2", direct: false }),
            "q-z-mine": question("q-z-mine", { chat: "g1", acting: "u1" }),
          },
          attention: {
            questions: { "q-a-other": "g1", "q-z-mine": "g1" },
            approvals: {},
            requests: {},
            takeovers: {},
          },
        }),
      ({ selectors }) => {
        // Another member's Question is L2 and stays out of the L1 attention
        // entries; the Group's own wait is the one direct entry.
        expect(selectors.attentionEntries().map(attentionId)).toEqual(["q-z-mine"]);
        expect(selectors.groupWaitingForMe(group("g1"))?.targetEntry.waitingOn).toBe("u1");
      },
    );
  });

  it("keeps local-owner, management-owner, and orphan-escalated L1 waits while excluding L2 and L3", () => {
    const localOwner = {
      ...approval("a-local", { chat: "g1", bot: "b1" }),
      conversation: "g1",
      waiting_on: "u1",
      can_answer: true,
      direct: true,
      owner_only: true,
    };
    const managementOwner = {
      ...approval("a-manage", { chat: "g1", bot: "b1" }),
      conversation: "g1",
      waiting_on: "u2",
      can_answer: true,
      direct: true,
      reason: "space_management",
    };
    const l2 = {
      ...approval("a-l2", { chat: "g1", bot: "b1" }),
      conversation: "g1",
      waiting_on: "u2",
      can_answer: true,
      direct: false,
    };
    const l3 = {
      ...approval("a-l3", { chat: "g1", bot: "b1" }),
      conversation: "g1",
      waiting_on: "u2",
      can_answer: false,
      direct: false,
      owner_only: true,
    };
    inRoot(
      () =>
        setup({
          groups: [group("g1")],
          questions: {
            "q-orphan": question("q-orphan", {
              chat: "g1",
              acting: "u2",
              direct: true,
              can_answer: true,
              waiting_on: "u2",
            }),
            "q-l2": question("q-l2", {
              chat: "g1",
              acting: "u2",
              direct: false,
              can_answer: true,
              waiting_on: "u2",
            }),
            "q-l3": question("q-l3", {
              chat: "g1",
              acting: "u2",
              direct: false,
              can_answer: false,
              waiting_on: "u2",
            }),
          },
          groupApprovals: {
            g1: [localOwner, managementOwner, l2, l3] as ChatState["groupApprovals"][string],
          },
          attention: {
            questions: { "q-orphan": "g1", "q-l2": "g1", "q-l3": "g1" },
            approvals: {
              "a-local": "g1",
              "a-manage": "g1",
              "a-l2": "g1",
              "a-l3": "g1",
            },
            requests: {},
            takeovers: {},
          },
        }),
      ({ selectors }) => {
        const entries = selectors.attentionEntries();
        expect(entries.map(attentionId).sort()).toEqual(["a-local", "a-manage", "q-orphan"]);
        const waiting = selectors.groupWaitingForMe(group("g1"));
        expect(waiting?.count).toBe(3);
        expect(waiting?.primaryKind).toBe("question");
        expect(waiting?.targetEntry.waitingOn).toBe("u2");
        expect(
          entries.find(
            (entry) => entry.kind === "approval" && entry.approval.approval === "a-local",
          )?.waitingOn,
        ).toBe("u1");
        expect(selectors.waitingBots()).toBe(1);
      },
    );
  });

  it("finds a Group takeover's Bot from the Run map when no projection names it", () => {
    inRoot(
      () =>
        setup(
          {
            groups: [group("g1")],
            waits: {
              "r-takeover": {
                reason: "control_request",
                text: "Look",
                request: "t1",
                answer: null,
              },
            },
            attention: {
              questions: {},
              approvals: {},
              requests: {},
              takeovers: { "r-takeover": "g1" },
            },
          },
          {},
          { "r-takeover": "b9" },
        ),
      ({ selectors }) => {
        const entry = selectors
          .attentionEntries()
          .find((known) => known.kind === "control_request");
        expect(entry?.bot).toBe("b9");
        expect(selectors.waitingBots()).toBe(1);
      },
    );
  });

  it("selects only the viewer's Run from Chat history and Group activity", () => {
    const messages = [
      message("m1", { kind: "user", id: "u1" }, "r1"),
      message("m2", { kind: "bot", id: "b1" }, "r1"),
      message("m3", { kind: "user", id: "u2" }, "r2"),
      message("m4", { kind: "user", id: "u1" }, "r3"),
      message("m5", { kind: "user", id: "u2" }, "r4"),
    ];
    const accountId = () => "u1";
    const ungrouped = () => false;
    const grouped = () => true;

    expect(newestRequestRun(messages, accountId, ungrouped)).toBe("r4");
    expect(historyRun(messages, false, accountId, ungrouped)).toBe("r4");
    expect(historyRun(messages, true, accountId, ungrouped)).toBe("r1");
    expect(newestRequestRun(messages, accountId, grouped)).toBe("r3");
    expect(historyRun(messages, false, accountId, grouped)).toBe("r3");
    // A yielded or stopped earlier Run that was followed by later Bot replies
    // (for example a queued Hosted Computer Run that yielded to foreground
    // chat and later resumed) must not be resurrected as a ghost "Stopped" row.
    const yieldedThenAnswered = [
      message("y1", { kind: "user", id: "u1" }, "r-yielded"),
      message("y2", { kind: "user", id: "u1" }, "r-chat"),
      message("y3", { kind: "bot", id: "b1" }, "r-chat"),
      message("y4", { kind: "bot", id: "b1" }, "r-ready"),
    ];
    expect(historyRun(yieldedThenAnswered, false, accountId, ungrouped)).toBe("r-chat");
    // An unanswered request at the tail (with no later Bot reply) still restores.
    expect(
      historyRun(
        [message("s1", { kind: "user", id: "u1" }, "r-stopped")],
        false,
        accountId,
        ungrouped,
      ),
    ).toBe("r-stopped");
    expect(
      newestRequestRun(
        [message("m6", { kind: "user", id: "u1" }, null, ["r5"])],
        accountId,
        grouped,
      ),
    ).toBe("r5");

    const current = group("g1", {
      status: "waiting",
      active_runs: [
        { run: "r1", bot: "b1", status: "waiting" },
        { run: "r3", bot: "b1", status: "running" },
        { run: "r4", bot: "b2", status: "running" },
      ],
    });
    const state: Pick<ChatState, "groupApprovals"> = { groupApprovals: {} };
    expect(ownGroupRun(state, current, messages, accountId)).toBe("r3");
    state.groupApprovals.g1 = [approval("a1", { run: "r1", acting: "u1" })];
    expect(ownGroupRun(state, current, messages, accountId)).toBe("r1");
    // A waiting Subagent Approval never hides the viewer's own active main Run.
    state.groupApprovals.g1 = [approval("a-sub", { run: "sub1", acting: "u1" })];
    expect(ownGroupRun(state, current, messages, accountId, (run) => run === "sub1")).toBe("r3");
    state.groupApprovals.g1 = [
      approval("a-sub-titled", { run: "sub2", acting: "u1", subagent_title: "Research" }),
    ];
    expect(ownGroupRun(state, current, messages, accountId)).toBe("r3");

    expect(isUnfinished("waiting")).toBe(true);
    expect(isUnfinished("succeeded")).toBe(false);
  });

  it("carries conversationId on Board audience approvals and counts them in waitingBots", () => {
    inRoot(
      () =>
        setup({
          attention: {
            questions: {},
            approvals: { ab1: "board1" },
            requests: {},
            takeovers: {},
          },
          groupApprovals: {
            board1: [
              {
                approval: "ab1",
                conversation: "board1",
                bot: null,
                tool: "shell",
                summary: "deploy",
                reason: "rule",
                cautions: [],
                waiting_on: "u2",
                decided: null,
                can_answer: true,
                direct: true,
              } as unknown as ChatState["groupApprovals"][string][number],
            ],
          },
        }),
      ({ selectors }) => {
        const entries = selectors.attentionEntries();
        expect(entries).toHaveLength(1);
        expect(entries[0]?.conversationId).toBe("board1");
        expect(entries[0]?.bot).toBeNull();
        expect(selectors.waitingBots()).toBe(1);
      },
    );
  });
});

describe("stopping a Conversation's main work", () => {
  it("offers Stop for a Waiting main Run after the main Run ended, never one arbitrary background item", () => {
    inRoot(
      () => {
        const current = chat("h1", {
          status: "failed",
          active_run: null,
          background: [
            {
              subagent: "s1",
              title: "Research",
              status: "running",
              run: "sub1",
              can_stop: true,
            },
          ],
        });
        return setup({
          activeChat: current,
          runs: { h1: { active: {}, last: "failed" } },
        });
      },
      ({ selectors, setChatState }) => {
        // Background work belongs to the work row's own snapshot stop, not
        // the main Run target; a Group header never picks one item from it.
        expect(selectors.canStop()).toBe(false);
        expect(selectors.canStop("sub1")).toBe(false);
        expect(selectors.canStop("ended-main")).toBe(false);

        // Another reader's Subagent in a Group is not this reader's target.
        setChatState((draft) => {
          draft.activeChat = null;
          draft.activeGroup = group("g1", {
            background: [
              {
                subagent: "s2",
                title: "Other",
                status: "running",
                run: "sub2",
                can_stop: false,
              },
            ],
          } as Partial<Group>);
        });
        flush();
        expect(selectors.canStop()).toBe(false);

        // A Waiting main Run that still holds the Chat stays stoppable when
        // the page follows nothing for it.
        setChatState((draft) => {
          draft.activeGroup = null;
          draft.activeChat = chat("h1", { status: "waiting", background: [] });
          draft.runs.h1 = { active: { r2: "waiting" }, last: null };
        });
        flush();
        expect(selectors.canStop()).toBe(true);
        expect(selectors.canStop("sub1")).toBe(false);
        expect(selectors.canStop("r2")).toBe(true);
      },
    );
  });

  it("hides queued and foreign-Group Runs from Group shownActivities", () => {
    const emptyActivity = (run: string, bot = "b1") => ({
      run,
      bot,
      step: 0,
      actions: [],
      plan: [],
      files: [],
      error: null,
      usage: null,
    });
    inRoot(
      () => {
        const current = group("g1", {
          status: "working",
          active_runs: [
            { run: "r-run", bot: "b1", status: "running" },
            { run: "r-queued-live", bot: "b1", status: "queued" },
            { run: "r-queued-summary", bot: "b1", status: "queued" },
            { run: "r-waiting", bot: "b2", status: "waiting" },
          ],
        });
        return setup(
          {
            activeGroup: current,
            groups: [current, group("g2", { status: "working" })],
            runs: {
              g1: {
                active: {
                  "r-run": "running",
                  "r-queued-live": "queued",
                  "r-waiting": "waiting",
                },
                last: null,
              },
              g2: { active: { "r-other-group": "running" }, last: null },
            },
          },
          {
            "r-run": "g1",
            "r-queued-live": "g1",
            "r-queued-summary": "g1",
            "r-waiting": "g1",
            "r-other-group": "g2",
          },
        );
      },
      ({ selectors, setGroupActivities, setChatState }) => {
        setGroupActivities({
          "r-run": emptyActivity("r-run", "b1"),
          "r-queued-live": emptyActivity("r-queued-live", "b1"),
          "r-queued-summary": emptyActivity("r-queued-summary", "b1"),
          "r-waiting": emptyActivity("r-waiting", "b2"),
          "r-other-group": emptyActivity("r-other-group", "b3"),
        });
        flush();
        expect(selectors.shownActivities().map((entry) => entry.run)).toEqual(["r-run"]);

        // Once the queued Run starts running, live state promotes it immediately.
        setChatState((draft) => {
          if (draft.runs.g1) draft.runs.g1.active["r-queued-live"] = "running";
        });
        flush();
        expect(selectors.shownActivities().map((entry) => entry.run)).toEqual([
          "r-run",
          "r-queued-live",
        ]);
      },
    );
  });

  it("reactively stamps threadId and rootRun onto Group shownActivities when RunRegistry updates later", () => {
    inRoot(
      () => {
        const registry = createRunRegistry();
        const current = group("g1", { status: "working" });
        const [chatState] = createStore<ChatState>({
          ...emptyChatState(),
          activeGroup: current,
          groups: [current],
          runs: { g1: { active: { "r-1": "running" }, last: null } },
        });
        const [account] = createSignal<Account | null>({
          id: "u1",
          display_name: "User",
          is_admin: false,
          role: "member",
        });
        const [plans] = createSignal<Record<string, PlanEntry[]>>({});
        const [liveActivity] = createSignal<RunActivity | null>(null);
        const [groupActivities] = createSignal<Record<string, RunActivity>>({
          "r-1": {
            run: "r-1",
            bot: "b1",
            step: 1,
            actions: [],
            plan: [],
            files: [],
            error: null,
            usage: null,
          },
        });
        registry.setChat("r-1", "g1");
        const selectors = createChatSelectors({
          account,
          activeConversation: () => chatState.activeGroup,
          activeId: () => chatState.activeGroup?.id ?? null,
          activity: liveActivity,
          chatState,
          followed: () => null,
          groupActivities,
          isSubagentRun: () => false,
          plans,
          runChatOf: (run) => registry.chatOf(run),
          runBotOf: () => "b1",
          runThreadOf: (run) => registry.threadOf(run),
          isRootRun: (run) => registry.isRootRun(run),
          workingPredecessor: () => null,
        });
        const shown = createMemo(() => selectors.shownActivities());
        return { registry, shown };
      },
      ({ registry, shown }) => {
        // Initially the activity exists with no threadId or rootRun.
        expect(shown()).toHaveLength(1);
        expect(shown()[0]?.threadId).toBeUndefined();
        expect(shown()[0]?.rootRun).toBeUndefined();

        // Later message/receipt ingestion records thread ownership and rootRun.
        flush(() => {
          registry.setThread("r-1", "m-root");
          registry.noteRootRun("r-1");
        });
        expect(shown()[0]?.threadId).toBe("m-root");
        expect(shown()[0]?.rootRun).toBe(true);

        // Forgetting the thread clears both threadId and rootRun reactively.
        flush(() => {
          registry.forgetThread("r-1");
        });
        expect(shown()[0]?.threadId).toBeUndefined();
        expect(shown()[0]?.rootRun).toBeUndefined();
      },
    );
  });
});
