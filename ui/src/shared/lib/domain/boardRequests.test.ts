import { describe, expect, it } from "vitest";

import type { Account, AttentionEntry, BoardView, Message, TaskView } from "@/shared/api";
import {
  attentionId,
  boardRequestsByBoard,
  boardRequestsFor,
  locateBoardRequestTask,
  locateRequestTask,
  taskRequestEntries,
} from "./boardRequests";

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

function task(id: string, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: id,
    group: "board1",
    root_message: `root-${id}`,
    thread: `thread-${id}`,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state: "blocked",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: id,
    ...overrides,
  };
}

function question(overrides: Record<string, unknown> = {}): AttentionEntry {
  return {
    kind: "question",
    question: {
      question: "q1",
      message: "m1",
      run: "r1",
      chat: "board1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "call1",
      input: { text: "Which one?", options: ["A", "B"] },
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
    detail: "Which one?",
    waitingOn: "u1",
    ...overrides,
  } as AttentionEntry;
}

function takeover(): AttentionEntry {
  return {
    kind: "takeover",
    run: "r2",
    wait: { reason: "takeover", request: "takeover1" },
    conversation: null,
    conversationId: "board1",
    bot: "b1",
    botName: "Scout",
    detail: "Take over the screen",
    waitingOn: "u1",
  } as AttentionEntry;
}

describe("Board requests", () => {
  it("keeps only a writable, active Board the caller can use", () => {
    const files = [question(), question({ conversationId: "board2" })];
    expect(boardRequestsFor(files, board(), account)).toHaveLength(1);
    expect(boardRequestsFor(files, board({ archived: true }), account)).toEqual([]);
    expect(
      boardRequestsFor(
        files,
        board({
          owner: "u2",
          members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
        }),
        account,
      ),
    ).toEqual([]);
  });

  it("groups requests by their own Board", () => {
    const grouped = boardRequestsByBoard(
      [question(), { ...takeover(), conversationId: "board2" } as AttentionEntry],
      [board(), board({ board: "board2", name: "Second" })],
      account,
    );
    expect([...grouped.keys()]).toEqual(["board1", "board2"]);
    expect(grouped.get("board2")?.[0]?.kind).toBe("takeover");
  });

  it("locates a Task from its Question Thread only with an explicit relation", () => {
    const rows = [task("t1"), task("t2")];
    const messages: Message[] = [
      {
        id: "m1",
        chat: "board1",
        author: { kind: "user", id: "u1" },
        acting: null,
        text: "Which one?",
        file: null,
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: "r1",
        runs: [],
        mentions: [],
        all_bots: false,
        thread_id: "thread-t2",
      },
    ];
    expect(locateBoardRequestTask(question(), "board1", rows, messages)?.task).toBe("t2");
  });

  it("uses a unique active Run but never guesses between Tasks", () => {
    const entry = takeover();
    expect(locateBoardRequestTask(entry, "board1", [task("t1", { active_run: "r2" })])?.task).toBe(
      "t1",
    );
    expect(
      locateBoardRequestTask(entry, "board1", [
        task("t1", { active_run: "r2" }),
        task("t2", { active_run: "r2" }),
      ]),
    ).toBeNull();
  });

  it("uses the authoritative request identity", () => {
    expect(attentionId(question())).toBe("q1");
    expect(attentionId(takeover())).toBe("takeover1");
  });

  it("locates a Group Task from the same explicit Thread or Run relation", () => {
    const groupTask = task("g1", { group: "group1", thread: "thread-g1" });
    const base = question() as Extract<AttentionEntry, { kind: "question" }>;
    const entry = question({
      conversationId: "group1",
      question: { ...base.question, chat: "group1", message: "thread-g1" },
    });
    expect(locateRequestTask(entry, [task("other"), groupTask])?.task).toBe("g1");
    // The same explicit Thread in a different container is not this request's Task.
    expect(
      locateRequestTask(entry, [task("b1", { group: "board1", thread: "thread-g1" })]),
    ).toBeNull();
  });

  it("projects one request identity once and keeps several requests on one Task", () => {
    const first = question();
    const second = question({
      question: {
        ...(first as Extract<AttentionEntry, { kind: "question" }>).question,
        question: "q2",
        input: { text: "Which colour?", options: ["A", "B"] },
      },
    });
    const approval = {
      kind: "approval",
      approval: {
        approval: "a1",
        run: "r9",
        bot: "b1",
        chat: "board1",
        thread: "thread-t1",
        action: "write",
        step: 1,
        tool: "write_file",
        summary: "Write the report",
        reason: "file_write",
      },
      conversation: null,
      conversationId: "board1",
      bot: "b1",
      botName: "Scout",
      detail: "Write the report",
      waitingOn: "u1",
    } as unknown as AttentionEntry;
    const rows = [task("t1", { root_message: "m1", thread: "m1", active_run: "r9" }), task("t2")];
    const grouped = taskRequestEntries([first, first, second, approval], rows);

    expect(grouped.t2).toBeUndefined();
    expect(grouped.t1?.map((item) => item.id)).toEqual(["q1", "q2", "a1"]);
    expect(grouped.t1?.map((item) => item.kind)).toEqual(["question", "question", "approval"]);
    expect(grouped.t1?.[0]?.summary).toBe("Which one?");
    expect(grouped.t1?.[2]?.summary).toBe("Write the report");
  });
});
