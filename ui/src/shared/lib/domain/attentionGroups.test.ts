import { describe, expect, it } from "vitest";
import type {
  Account,
  AttentionEntry,
  BoardTaskOutcome,
  BoardView,
  Group,
  SummonAttentionItem,
  TaskRequestAttentionItem,
} from "@/shared/api";
import {
  EMPTY_ATTENTION_GROUPS,
  outcomeDeliverables,
  projectAttentionGroups,
} from "./attentionGroups";

const account: Account = {
  id: "u1",
  display_name: "Ada",
  is_admin: false,
  role: "member",
};

function board(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    ...overrides,
  };
}

function group(overrides: Partial<Group> = {}): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "English",
    created: "2026-01-01T00:00:00.000Z",
    members: [],
    status: "idle",
    active_runs: [],
    ...overrides,
  };
}

function entry(id: string, overrides: Partial<AttentionEntry> = {}): AttentionEntry {
  return {
    kind: "question",
    question: {
      question: id,
      message: `m-${id}`,
      run: `r-${id}`,
      chat: "board1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: `call-${id}`,
      input: { text: `Question ${id}`, options: ["A", "B"] },
      decision: null,
      answer: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    },
    conversation: null,
    conversationId: "board1",
    bot: "b1",
    botName: "Scout",
    detail: `Question ${id}`,
    waitingOn: "u1",
    ...overrides,
  } as AttentionEntry;
}

function outcome(overrides: Partial<BoardTaskOutcome> = {}): BoardTaskOutcome {
  return {
    board: "board1",
    board_name: "Launch",
    task: "t1",
    thread: "th1",
    title: "Prepare launch",
    state: "completed",
    result_hint: "Done",
    files: [],
    pages: [],
    at: "2026-01-01T09:00:00.000Z",
    seq: "10",
    ...overrides,
  };
}

function project(overrides: Partial<Parameters<typeof projectAttentionGroups>[0]> = {}) {
  return projectAttentionGroups({
    entries: [],
    outcomes: [],
    boards: [board()],
    groups: [group()],
    account,
    ...overrides,
  });
}

describe("the shared attention projection", () => {
  it("keeps waiting entries exactly as ordered and separates failures from finishes", () => {
    const entries = [entry("q-b"), entry("q-a")];
    const view = project({
      entries,
      outcomes: [
        outcome({ task: "t-fail", state: "failed", result_hint: "Timed out" }),
        outcome({ task: "t-done", state: "completed" }),
      ],
    });
    expect(view.waiting).toEqual(entries);
    expect(view.waiting[0]).toBe(entries[0]);
    expect(view.counts).toEqual({ waiting: 2, retryable: 1, progress: 0, done: 1 });
    expect(view.retryable.map((row) => row.task)).toEqual(["t-fail"]);
    expect(view.done.map((row) => row.task)).toEqual(["t-done"]);
  });

  it("snapshots summons and Task requests and counts all three in waiting", () => {
    const summon: SummonAttentionItem = {
      summon: "s1",
      message: "m1",
      conversation: "g1",
      conversation_kind: "group",
      thread: "t1",
      bot: "b1",
      run: "r1",
      kind: "decision",
      reason: "Pick a rollout",
      users: [],
      tasks: [],
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "1",
    };
    const taskRequest: TaskRequestAttentionItem = {
      task: "tk1",
      board: "board1",
      conversation_kind: "board",
      board_name: "Launch",
      thread: "t2",
      title: "Sync files",
      kind: "failed",
      state: "in_progress",
      reason: "Network down",
      bot: "b1",
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "2",
    };
    const view = project({
      entries: [entry("q1")],
      summons: [summon],
      taskRequests: [taskRequest],
    });
    expect(view.counts.waiting).toBe(3);
    expect(view.waiting).toHaveLength(1);
    expect(view.summons).toEqual([summon]);
    expect(view.taskRequests).toEqual([taskRequest]);
    expect(EMPTY_ATTENTION_GROUPS.summons).toEqual([]);
    expect(EMPTY_ATTENTION_GROUPS.taskRequests).toEqual([]);
  });

  it("counts one completed Task once however many Files and Pages it delivered", () => {
    const view = project({
      outcomes: [
        outcome({
          task: "t-one",
          files: [
            { id: "f1", name: "one.pdf" },
            { id: "f2", name: "two.pdf" },
            { id: "f3", name: "three.pdf" },
          ],
          pages: [{ id: "p1", title: "Plan" }],
        }),
        outcome({ task: "t-two", seq: "11", title: "Second", files: [] }),
      ],
    });
    expect(view.counts.done).toBe(2);
    expect(view.done.map((row) => row.task)).toEqual(["t-one", "t-two"]);
    expect(view.done[0]?.files).toHaveLength(3);
    expect(view.done[0]?.pages).toEqual([{ id: "p1", title: "Plan" }]);
  });

  it("deduplicates by Task identity and takes the newest state", () => {
    const view = project({
      outcomes: [
        outcome({ task: "t1", state: "failed", seq: "9", result_hint: "Old failure" }),
        outcome({ task: "t1", state: "completed", seq: "12", result_hint: "Now done" }),
        outcome({ task: "t2", state: "completed", seq: "11" }),
        outcome({ task: "t2", state: "failed", seq: "8", result_hint: "Old failure" }),
      ],
    });
    expect(view.counts).toEqual({ waiting: 0, retryable: 0, progress: 0, done: 2 });
    expect(view.done.map((row) => [row.task, row.state, row.seq])).toEqual([
      ["t1", "completed", "12"],
      ["t2", "completed", "11"],
    ]);
    expect(view.done[0]?.result_hint).toBe("Now done");
  });

  it("offers retry only while the current authority may reopen the Task", () => {
    const member = board({
      owner: "u2",
      members: [
        { member: { kind: "user", id: "u1" }, role: "post" },
        { member: { kind: "user", id: "u3" }, role: "read" },
      ],
    });
    expect(
      project({
        boards: [member],
        outcomes: [outcome({ task: "t1", state: "failed" })],
      }).counts.retryable,
    ).toBe(1);
    expect(
      project({
        boards: [
          board({
            owner: "u2",
            members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
          }),
        ],
        outcomes: [outcome({ task: "t1", state: "failed" })],
      }),
    ).toMatchObject({
      counts: { retryable: 0, progress: 1 },
      progress: [{ task: "t1", state: "failed" }],
    });
  });

  it("keeps an archived failed Task as read-only progress and drops unreadable results", () => {
    const unreadable = board({
      board: "board2",
      owner: "u2",
      members: [{ member: { kind: "user", id: "u9" }, role: "manage" }],
    });
    const view = project({
      boards: [board({ archived: true }), unreadable],
      outcomes: [
        outcome({ task: "t-archived", state: "failed" }),
        outcome({ task: "t-archived-done", state: "completed" }),
        outcome({ task: "t-secret", state: "failed", board: "board2" }),
        outcome({ task: "t-secret-done", state: "completed", board: "board2" }),
      ],
    });
    expect(view.counts).toEqual({ waiting: 0, retryable: 0, progress: 1, done: 1 });
    expect(view.progress.map((row) => row.task)).toEqual(["t-archived"]);
    expect(view.done.map((row) => row.task)).toEqual(["t-archived-done"]);
  });

  it("never offers retry for an unknown or missing container", () => {
    const view = project({
      boards: [],
      groups: [],
      outcomes: [
        outcome({ task: "t-missing", state: "failed", board: "gone" }),
        outcome({ task: "t-missing-done", state: "completed", board: "gone" }),
      ],
    });
    expect(view.counts).toEqual({ waiting: 0, retryable: 0, progress: 1, done: 1 });
    expect(view.progress[0]?.task).toBe("t-missing");
    expect(view.done[0]?.task).toBe("t-missing-done");
  });

  it("checks Group posting authority and Group readability", () => {
    const post = group({
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "post" }],
    });
    expect(
      project({
        boards: [],
        groups: [post],
        outcomes: [outcome({ task: "t1", state: "failed", board: "g1" })],
      }).counts,
    ).toEqual({ waiting: 0, retryable: 1, progress: 0, done: 0 });
    expect(
      project({
        boards: [],
        groups: [
          group({
            owner: "u2",
            members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
          }),
        ],
        outcomes: [outcome({ task: "t1", state: "failed", board: "g1" })],
      }),
    ).toMatchObject({ counts: { retryable: 0, progress: 1 } });
    expect(
      project({
        boards: [],
        groups: [group({ owner: "u2" })],
        outcomes: [
          outcome({ task: "t1", state: "failed", board: "g1" }),
          outcome({ task: "t2", state: "completed", board: "g1" }),
        ],
      }).counts,
    ).toEqual({ waiting: 0, retryable: 0, progress: 0, done: 0 });
    expect(
      project({
        boards: [],
        groups: [group({ owner: "u2", everyone: "post" })],
        outcomes: [outcome({ task: "t1", state: "failed", board: "g1" })],
      }).counts,
    ).toEqual({ waiting: 0, retryable: 1, progress: 0, done: 0 });
  });

  it("lists only completed deliverables, deduplicated and capped", () => {
    const view = project({
      outcomes: [
        outcome({
          task: "t-fail",
          state: "failed",
          files: [{ id: "failed-file", name: "failed.txt" }],
          pages: [{ id: "failed-page", title: "Failed page" }],
        }),
        outcome({
          task: "t1",
          files: [
            { id: "f1", name: "one.pdf" },
            { id: "f2", name: "two.pdf" },
          ],
          pages: [{ id: "p1", title: "Plan" }],
        }),
        outcome({
          task: "t2",
          seq: "11",
          files: [
            { id: "f2", name: "two.pdf" },
            { id: "f3", name: "three.pdf" },
          ],
          pages: [{ id: "p2", title: "Last" }],
        }),
      ],
    });
    expect(outcomeDeliverables(view.done)).toEqual([
      { key: "file:f1", kind: "file", id: "f1", label: "one.pdf" },
      { key: "file:f2", kind: "file", id: "f2", label: "two.pdf" },
      { key: "page:p1", kind: "page", id: "p1", label: "Plan" },
      { key: "file:f3", kind: "file", id: "f3", label: "three.pdf" },
    ]);
    // A failed Task's materials never stand in for completed work.
    expect(outcomeDeliverables(view.done).some((entry) => entry.id === "failed-file")).toBe(false);
  });

  it("is empty when nothing waits and no outcome is visible", () => {
    expect(project({ boards: [], groups: [] })).toEqual(EMPTY_ATTENTION_GROUPS);
  });
});
