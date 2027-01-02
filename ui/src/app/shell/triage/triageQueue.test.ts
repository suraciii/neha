import { describe, expect, it } from "vitest";
import type {
  AttentionEntry,
  AttentionItem,
  BoardView,
  Bot,
  Chat,
  Group,
  SummonAttentionItem,
  TaskRequestAttentionItem,
} from "@/shared/api";
import {
  buildTriageItems,
  buildTriageProjection,
  EXPIRY_SOON_MS,
  evaluateVerticalSwipe,
  moveKeyToEnd,
  nearestVisibleKey,
  partitionQueue,
  reconcileTriageOrder,
  sortTriageItems,
  summarizeHandled,
  type TriageItem,
  triageBucket,
  triageProgress,
  unconfirmedAttentionCount,
  uuidV7Time,
} from "./triageQueue";

const BASE = Date.UTC(2026, 0, 1, 9, 0, 0);

function uuid7At(ms: number, tail = 1): string {
  const hex = ms.toString(16).padStart(12, "0");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-7000-8000-${tail.toString(16).padStart(12, "0")}`;
}

function bot(id: string, name: string): Bot {
  return { id, name, owner: "u1" } as unknown as Bot;
}

function chat(id: string, botId = "b1"): Chat {
  return { id, bot: botId, kind: "chat" } as unknown as Chat;
}

function group(id: string, name: string): Group {
  return { id, name, members: [] } as unknown as Group;
}

function board(id: string, name: string): BoardView {
  return { board: id, name, members: [] } as unknown as BoardView;
}

function approvalEntry(
  id: string,
  conversationId: string,
  overrides: Record<string, unknown> = {},
) {
  return {
    kind: "approval",
    approval: {
      approval: id,
      run: `r-${id}`,
      bot: "b1",
      chat: conversationId,
      action: "act",
      step: 1,
      tool: "shell",
      summary: "Run a command",
      reason: "rule",
      rule: null,
      ...overrides,
    },
    conversation: chat(conversationId),
    bot: "b1",
    botName: "Scout",
    detail: "Run a command",
    waitingOn: "u1",
  } as unknown as AttentionEntry;
}

function questionEntry(
  id: string,
  conversationId: string,
  options: string[] = ["Staging", "Production"],
) {
  return {
    kind: "question",
    question: {
      question: id,
      answer: null,
      message: `m-${id}`,
      run: `r-${id}`,
      chat: conversationId,
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: `call-${id}`,
      input: { text: "Which environment?", options },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    },
    conversation: chat(conversationId),
    bot: "b1",
    botName: "Scout",
    detail: "Which environment?",
    waitingOn: "u1",
  } as unknown as AttentionEntry;
}

function summon(
  id: string,
  conversation: string,
  overrides: Partial<SummonAttentionItem> = {},
): SummonAttentionItem {
  return {
    summon: id,
    message: `m-${id}`,
    conversation,
    conversation_kind: "group",
    bot: "b1",
    run: `r-${id}`,
    kind: "decision",
    reason: "Need a decision",
    waiting_on: "u1",
    created_at: new Date(BASE + 60_000).toISOString(),
    seq: "2",
    ...overrides,
  };
}

function taskRequest(
  task: string,
  boardId: string,
  overrides: Partial<TaskRequestAttentionItem> = {},
): TaskRequestAttentionItem {
  return {
    task,
    board: boardId,
    conversation_kind: "board",
    board_name: "Launch Board",
    thread: `th-${task}`,
    title: `Task ${task}`,
    kind: "failed",
    state: "in_progress",
    bot: "b2",
    waiting_on: "u1",
    created_at: new Date(BASE + 120_000).toISOString(),
    seq: "3",
    ...overrides,
  };
}

function item(overrides: Partial<TriageItem>): TriageItem {
  return {
    key: "k1",
    identity: "k1",
    source: "wait",
    kind: "summon",
    conversationId: "g1",
    conversationKind: "group",
    threadId: null,
    focusMessageId: null,
    botId: "b1",
    botName: "Scout",
    conversationName: "Launch",
    title: "Launch",
    summary: "Need a decision",
    createdAt: new Date(BASE).toISOString(),
    expiresAt: null,
    containerKey: "g1\u0000",
    quick: false,
    bucket: 3,
    ...overrides,
  };
}

describe("the triage queue model", () => {
  it("reads a UUIDv7 creation instant and ignores short fixtures", () => {
    const id = uuid7At(BASE, 7);
    expect(uuidV7Time(id)).toBe(new Date(BASE).toISOString());
    expect(uuidV7Time("a1")).toBeNull();
  });

  it("builds hard waits, summons, and task requests with hard-wait and summon precedence", () => {
    const entries = [
      approvalEntry("a1", "h1", { expires_at: new Date(BASE + EXPIRY_SOON_MS / 2).toISOString() }),
      questionEntry("q1", "h1"),
      questionEntry("q2", "h2"),
    ];
    const items = buildTriageItems({
      entries,
      chats: [chat("h1"), chat("h2")],
      groups: [group("g1", "Launch")],
      boards: [board("bd1", "Launch Board")],
      bots: [bot("b1", "Scout"), bot("b2", "Builder")],
      summons: [
        // Same container as the hard wait: suppressed for this round.
        summon("s-suppressed", "h1", { conversation_kind: "chat", thread: undefined }),
        summon("s1", "g1", { thread: "th1", tasks: ["t1"] }),
      ],
      taskRequests: [
        // Covered by the summon's task list.
        taskRequest("t1", "bd1"),
        taskRequest("t2", "bd1"),
      ],
      attentionItems: [
        {
          id: "a1",
          kind: "approval",
          conversation: "h1",
          conversation_kind: "chat",
          bot: "b1",
          run: "r-a1",
          created_at: new Date(BASE - 30_000).toISOString(),
          waiting_on: "u1",
          summary: "Run a command",
          expires_at: new Date(BASE + 10_000).toISOString(),
        } as AttentionItem,
      ],
    });
    const keys = items.map((known) => known.key);
    expect(keys).toContain("a1");
    expect(keys).toContain("q1");
    expect(keys).toContain("q2");
    expect(keys).toContain("summon:s1");
    expect(keys).toContain("task:t2");
    expect(keys).not.toContain("summon:s-suppressed");
    expect(keys).not.toContain("task:t1");
    const approval = items.find((known) => known.key === "a1");
    expect(approval?.createdAt).toBe(new Date(BASE - 30_000).toISOString());
    expect(approval?.expiresAt).toBe(new Date(BASE + 10_000).toISOString());
    expect(approval?.bucket).toBe(0);
    expect(items.find((known) => known.key === "task:t2")?.kind).toBe("failed");
    expect(items.find((known) => known.key === "summon:s1")?.botName).toBe("Scout");
  });

  it("sorts by bucket priority and groups only within a bucket", () => {
    const items: TriageItem[] = [
      item({
        key: "later",
        containerKey: "g2",
        createdAt: new Date(BASE + 30_000).toISOString(),
        expiresAt: new Date(BASE + 60_000).toISOString(),
      }),
      item({
        key: "a-failed",
        kind: "failed",
        containerKey: "g1",
        createdAt: new Date(BASE + 20_000).toISOString(),
      }),
      item({
        key: "a-quick",
        kind: "approval",
        quick: true,
        containerKey: "g1",
        createdAt: new Date(BASE + 10_000).toISOString(),
      }),
      item({
        key: "b-early",
        containerKey: "g2",
        createdAt: new Date(BASE).toISOString(),
      }),
    ];
    const ordered = sortTriageItems(items, BASE);
    expect(ordered.map((known) => known.key)).toEqual(["later", "a-quick", "a-failed", "b-early"]);
    expect(ordered[0]?.bucket).toBe(0);
    expect(
      triageBucket(
        { expiresAt: new Date(BASE + 5_000).toISOString(), quick: false, kind: "summon" },
        BASE,
      ),
    ).toBe(0);
    expect(triageBucket({ expiresAt: null, quick: true, kind: "approval" }, BASE)).toBe(1);
    expect(triageBucket({ expiresAt: null, quick: false, kind: "failed" }, BASE)).toBe(2);
    expect(triageBucket({ expiresAt: null, quick: false, kind: "summon" }, BASE)).toBe(3);
    const partition = partitionQueue(ordered);
    expect(partition.expiring.map((known) => known.key)).toEqual(["later"]);
    expect(partition.pending.map((known) => known.key)).toEqual(["a-quick", "a-failed", "b-early"]);
  });

  it("counts progress against remaining plus handled", () => {
    expect(triageProgress(["a", "b", "c"], "b", 2)).toEqual({ position: 4, total: 5 });
    expect(triageProgress(["a", "b"], null, 0)).toEqual({ position: 1, total: 2 });
    expect(triageProgress([], "a", 3)).toEqual({ position: 3, total: 3 });
  });

  it("picks the nearest visible neighbour and keeps confirmed mutes out of remaining", () => {
    const visible = new Set(["b", "d"]);
    expect(nearestVisibleKey(["a", "b", "c", "d"], "a", visible)).toBe("b");
    expect(nearestVisibleKey(["a", "b", "c", "d"], "c", visible)).toBe("d");
    expect(nearestVisibleKey(["a", "b", "c", "d"], "d", visible)).toBe("d");
    expect(nearestVisibleKey(["a", "b", "c"], "x", visible)).toBe("b");
    expect(nearestVisibleKey(["a"], "a", new Set(["a"]))).toBe("a");
    expect(nearestVisibleKey([], "a", visible)).toBeNull();

    const projection = buildTriageProjection({
      entries: [questionEntry("g1", "g1")],
      groups: [group("g1", "Work")],
      notificationMuteState: (scope) =>
        scope.kind === "group" && scope.group === "g1" ? "muted" : "unmuted",
      notificationMuteCurrent: () => true,
    });
    expect(projection.items).toEqual([]);
    expect(projection.withheld.map((item) => item.key)).toEqual(["g1"]);
    expect(projection.mutedKeys).toEqual(["g1"]);
  });

  it("reconciles new, removed, settling, and handled keys without reordering the round", () => {
    const initial = reconcileTriageOrder({
      previousOrder: [],
      liveKeys: ["a", "b"],
      currentKey: null,
      handledKeys: new Set(),
      initialized: false,
    });
    expect(initial).toMatchObject({
      order: ["a", "b"],
      added: [],
      removed: [],
      currentKey: "a",
      currentRemoved: false,
      initialized: true,
    });
    const appended = reconcileTriageOrder({
      previousOrder: ["a", "b"],
      liveKeys: ["a", "b", "c"],
      currentKey: "b",
      handledKeys: new Set(),
      initialized: true,
    });
    expect(appended).toMatchObject({
      order: ["a", "b", "c"],
      added: ["c"],
      currentKey: "b",
      currentRemoved: false,
    });
    const currentRemoved = reconcileTriageOrder({
      previousOrder: ["a", "b", "c"],
      liveKeys: ["a", "c"],
      currentKey: "b",
      handledKeys: new Set(),
      initialized: true,
    });
    expect(currentRemoved).toMatchObject({
      order: ["a", "c"],
      removed: ["b"],
      currentKey: "c",
      currentRemoved: true,
    });
    const lastRemoved = reconcileTriageOrder({
      previousOrder: ["a", "b", "c"],
      liveKeys: ["a", "b"],
      currentKey: "c",
      handledKeys: new Set(),
      initialized: true,
    });
    expect(lastRemoved.currentKey).toBe("b");
    const settling = reconcileTriageOrder({
      previousOrder: ["a", "b"],
      liveKeys: ["a"],
      currentKey: "b",
      handledKeys: new Set(),
      settlingKey: "b",
      initialized: true,
    });
    expect(settling).toMatchObject({
      order: ["a", "b"],
      currentKey: "b",
      currentRemoved: false,
    });
    const handled = reconcileTriageOrder({
      previousOrder: ["a"],
      liveKeys: ["a", "b"],
      currentKey: "a",
      handledKeys: new Set(["b"]),
      initialized: true,
    });
    expect(handled.added).toEqual([]);
    expect(handled.order).toEqual(["a"]);
  });

  it("moves a key to the end and evaluates only deliberate vertical swipes", () => {
    expect(moveKeyToEnd(["a", "b", "c"], "b")).toEqual(["a", "c", "b"]);
    expect(moveKeyToEnd(["a"], "missing")).toEqual(["a"]);
    const base = {
      dx: 0,
      dy: -80,
      elapsedMs: 200,
      fromScrollable: true,
      atTop: false,
      atBottom: true,
      interactive: false,
      hasPrevious: true,
      canMoveEnd: true,
      receiptActive: false,
      fromReceipt: false,
    };
    expect(evaluateVerticalSwipe(base)).toBe("move-end");
    expect(evaluateVerticalSwipe({ ...base, interactive: true })).toBeNull();
    expect(evaluateVerticalSwipe({ ...base, atBottom: false })).toBeNull();
    expect(evaluateVerticalSwipe({ ...base, canMoveEnd: false })).toBeNull();
    expect(evaluateVerticalSwipe({ ...base, dy: -50 })).toBeNull();
    expect(evaluateVerticalSwipe({ ...base, dy: -80, dx: 60 })).toBeNull();
    expect(evaluateVerticalSwipe({ ...base, elapsedMs: 1_000 })).toBeNull();
    expect(
      evaluateVerticalSwipe({ ...base, dy: 80, dx: 0, fromScrollable: false, atTop: true }),
    ).toBe("previous");
    expect(
      evaluateVerticalSwipe({ ...base, dy: 80, dx: 0, fromScrollable: true, atTop: false }),
    ).toBeNull();
    expect(
      evaluateVerticalSwipe({
        ...base,
        dy: 80,
        dx: 0,
        fromScrollable: false,
        receiptActive: true,
        fromReceipt: true,
      }),
    ).toBe("restore-moved");
    expect(
      evaluateVerticalSwipe({ ...base, dy: 80, dx: 0, hasPrevious: false, fromScrollable: false }),
    ).toBeNull();
  });

  it("summarizes handled items by distinct Bot", () => {
    const items = new Map<string, TriageItem>([
      ["a", item({ key: "a", botId: "b1" })],
      ["b", item({ key: "b", botId: "b2" })],
      ["c", item({ key: "c", botId: "b1" })],
      ["d", item({ key: "d", botId: null })],
    ]);
    expect(summarizeHandled(new Set(["a", "b", "c", "d"]), items)).toEqual({
      handled: 4,
      bots: 2,
    });
  });
  it("filters muted containers and keeps another Bot's summon in the same Group root", () => {
    const groups = [group("g1", "Launch"), group("g2", "Quiet")];
    const bots = [bot("b1", "Scout"), bot("b2", "Builder")];
    const entries = [approvalEntry("a1", "g1"), approvalEntry("a2", "g2")];
    const summons = [
      summon("s-same-bot", "g1", { bot: "b1", thread: null }),
      summon("s-other-bot", "g1", { bot: "b2", thread: null }),
    ];
    const all = buildTriageItems({ entries, summons, groups, bots });
    expect(all.map((known) => known.key)).toEqual(
      expect.arrayContaining(["a1", "a2", "summon:s-other-bot"]),
    );
    expect(all.map((known) => known.key)).not.toContain("summon:s-same-bot");

    const muted = buildTriageItems({
      entries,
      summons,
      groups,
      bots,
      notificationMuted: (scope) => scope.kind === "group" && scope.group === "g2",
    });
    expect(muted.map((known) => known.key)).toEqual(
      expect.arrayContaining(["a1", "summon:s-other-bot"]),
    );
    expect(muted.map((known) => known.key)).not.toContain("a2");

    const spaceMuted = buildTriageItems({
      entries,
      summons,
      groups,
      bots,
      notificationMuted: (scope) => scope.kind === "space",
    });
    expect(spaceMuted).toEqual([]);
  });

  it("filters board- and Bot-muted items including Task requests", () => {
    const boards = [
      board("bd1", "Launch Board"),
      board("bd2", "Ops Board"),
      board("bd3", "Growth Board"),
      board("bd4", "Open Board"),
    ];
    const bots = [bot("b1", "Scout"), bot("b2", "Builder")];
    const input = {
      entries: [approvalEntry("a1", "h1")],
      summons: [
        summon("s-board", "bd1", {
          conversation_kind: "board",
          bot: "b2",
          thread: "th-s-board",
        }),
        summon("s-bot", "g1", { bot: "b1", thread: "th-s-bot" }),
      ],
      taskRequests: [
        taskRequest("t-board", "bd2", { bot: "b2", thread: "th-t-board" }),
        taskRequest("t-bot", "bd3", { bot: "b1", thread: "th-t-bot" }),
        taskRequest("t-open", "bd4", { bot: "b2", thread: "th-t-open" }),
      ],
      boards,
      groups: [group("g1", "Launch")],
      chats: [chat("h1")],
      bots,
    };
    const all = buildTriageItems(input);
    expect(all.map((known) => known.key)).toEqual(
      expect.arrayContaining([
        "a1",
        "summon:s-board",
        "summon:s-bot",
        "task:t-board",
        "task:t-bot",
        "task:t-open",
      ]),
    );

    const boardMuted = buildTriageItems({
      ...input,
      notificationMuted: (scope) =>
        scope.kind === "board" && (scope.board === "bd1" || scope.board === "bd2"),
    });
    expect(boardMuted.map((known) => known.key)).not.toContain("summon:s-board");
    expect(boardMuted.map((known) => known.key)).not.toContain("task:t-board");
    expect(boardMuted.map((known) => known.key)).toEqual(
      expect.arrayContaining(["a1", "summon:s-bot", "task:t-bot", "task:t-open"]),
    );

    const botMuted = buildTriageItems({
      ...input,
      notificationMuted: (scope) => scope.kind === "bot" && scope.bot === "b1",
    });
    expect(botMuted.map((known) => known.key)).not.toContain("a1");
    expect(botMuted.map((known) => known.key)).not.toContain("summon:s-bot");
    expect(botMuted.map((known) => known.key)).not.toContain("task:t-bot");
    expect(botMuted.map((known) => known.key)).toEqual(
      expect.arrayContaining(["summon:s-board", "task:t-board", "task:t-open"]),
    );
  });

  it("withholds unconfirmed mute scopes from the deck without guessing their kind", () => {
    const groups = [group("g1", "Launch")];
    const chats = [chat("h1")];
    const bots = [bot("b1", "Scout")];
    const entries = [
      questionEntry("q-live", "h1"),
      questionEntry("q-quiet", "g1"),
      questionEntry("q-unknown", "nowhere"),
    ];
    const input = { entries, chats, groups, bots };
    const unconfirmed = buildTriageItems({
      ...input,
      notificationMuteState: (scope) => {
        if (scope.kind === "group" && scope.group === "g1") return "unknown";
        return "unmuted";
      },
    });
    expect(unconfirmed.map((known) => known.key)).toEqual(["q-live"]);
    expect(
      unconfirmedAttentionCount({
        ...input,
        notificationMuteState: (scope) => {
          if (scope.kind === "group" && scope.group === "g1") return "unknown";
          return "unmuted";
        },
      }),
    ).toBe(2);

    // An old Space item with no raw metadata and no local list confirming its
    // container kind is withheld too: a Group/Board mute could still apply.
    const unknownKind = buildTriageItems({
      entries: [questionEntry("q-old", "nowhere")],
      chats,
      groups: [],
      boards: [],
      notificationMuteState: () => "unmuted",
    });
    expect(unknownKind).toEqual([]);
    expect(
      unconfirmedAttentionCount({
        entries: [questionEntry("q-old", "nowhere")],
        chats,
        groups: [],
        boards: [],
        notificationMuteState: () => "unmuted",
      }),
    ).toBe(1);
  });

  it("treats an old-generation conservative mute as unconfirmed, not resolved", () => {
    const input = {
      entries: [questionEntry("q1", "h1")],
      chats: [chat("h1")],
      groups: [],
      bots: [bot("b1", "Scout")],
    };
    const spaceMuted = (scope: { kind: string }) =>
      scope.kind === "space" ? ("muted" as const) : ("unmuted" as const);
    expect(
      buildTriageItems({
        ...input,
        notificationMuteState: spaceMuted,
        notificationMuteCurrent: () => false,
      }),
    ).toEqual([]);
    expect(
      unconfirmedAttentionCount({
        ...input,
        notificationMuteState: spaceMuted,
        notificationMuteCurrent: () => false,
      }),
    ).toBe(1);
    expect(
      buildTriageItems({
        ...input,
        notificationMuteState: spaceMuted,
        notificationMuteCurrent: () => true,
      }),
    ).toEqual([]);
    expect(
      unconfirmedAttentionCount({
        ...input,
        notificationMuteState: spaceMuted,
        notificationMuteCurrent: () => true,
      }),
    ).toBe(0);
  });

  it("resolves the raw item's conversation and bot over mismatched entry fields", () => {
    const entries = [questionEntry("q1", "h1")];
    const attentionItems = [
      {
        id: "q1",
        kind: "question",
        conversation: "g1",
        conversation_kind: "group",
        bot: "b2",
        run: "r-q1",
        created_at: new Date(BASE).toISOString(),
        waiting_on: "u1",
        summary: "Which environment?",
      } as unknown as AttentionItem,
    ];
    const input = {
      entries,
      attentionItems,
      chats: [chat("h1")],
      groups: [group("g1", "Launch")],
      bots: [bot("b1", "Scout"), bot("b2", "Builder")],
    };
    const mutedGroup = buildTriageItems({
      ...input,
      notificationMuteState: (scope) =>
        scope.kind === "group" && scope.group === "g1" ? "muted" : "unmuted",
    });
    expect(mutedGroup.map((known) => known.key)).toEqual([]);
    const mutedBot = buildTriageItems({
      ...input,
      notificationMuteState: (scope) =>
        scope.kind === "bot" && scope.bot === "b2" ? "muted" : "unmuted",
    });
    expect(mutedBot.map((known) => known.key)).toEqual([]);
    const open = buildTriageItems({ ...input, notificationMuteState: () => "unmuted" });
    expect(open.map((known) => known.key)).toEqual(["q1"]);
    expect(open[0]?.conversationId).toBe("g1");
    expect(open[0]?.botId).toBe("b2");
  });

  it("does not let a suppressed summon swallow another topic's Task or duplicate a topic", () => {
    const groups = [group("g1", "Launch")];
    const bots = [bot("b1", "Scout"), bot("b2", "Builder")];
    const entries = [approvalEntry("a1", "g1")];
    const suppressed = buildTriageItems({
      entries,
      groups,
      bots,
      summons: [summon("s1", "g1", { bot: "b1", thread: null, tasks: ["t-other"] })],
      taskRequests: [taskRequest("t-other", "bd1", { bot: "b2", thread: "th-other" })],
    });
    expect(suppressed.map((known) => known.key)).toContain("task:t-other");

    const noTasks = buildTriageItems({
      entries: [],
      groups: [],
      bots,
      summons: [
        summon("s-topic", "bd1", {
          conversation_kind: "board",
          bot: "b2",
          thread: "th1",
          tasks: [],
        }),
      ],
      taskRequests: [taskRequest("t-topic", "bd1", { bot: "b2", thread: "th1" })],
    });
    expect(noTasks.map((known) => known.key)).toEqual(["summon:s-topic"]);

    const duplicate = buildTriageItems({
      entries: [],
      summons: [
        summon("s-first", "g1", { message: "m-same" }),
        summon("s-second", "g1", { message: "m-same" }),
      ],
    });
    expect(duplicate.map((known) => known.key)).toEqual(["summon:s-first"]);
  });

  it("resolves a Group question's Thread from its active Run for same-topic dedupe", () => {
    const groupWithRun = {
      ...group("g1", "Launch"),
      active_runs: [{ run: "r-q1", bot: "b1", status: "waiting", thread_id: "th1" }],
    } as unknown as Group;
    const items = buildTriageItems({
      entries: [questionEntry("q1", "g1")],
      groups: [groupWithRun],
      summons: [summon("s-same-thread", "g1", { thread: "th1", bot: "b1" })],
    });
    expect(items.map((known) => known.key)).toEqual(["q1"]);
  });
  it("resolves a Board question's Thread from the Task rather than its reply Message", () => {
    const items = buildTriageItems({
      entries: [questionEntry("q1", "bd1")],
      boards: [board("bd1", "Launch Board")],
      tasks: [
        {
          task: "t1",
          group: "bd1",
          root_message: "m-root",
          thread: "m-root",
          active_run: "r-q1",
          state: "in_progress",
          claimed_by: "b1",
        } as never,
      ],
    });
    expect(items[0]?.threadId).toBe("m-root");
    expect(items[0]?.containerKey).toBe("bd1\u0000m-root");
  });
});
