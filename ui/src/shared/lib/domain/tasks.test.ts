import { describe, expect, it } from "vitest";

import type { TaskState, TaskView } from "@/shared/api";
import {
  boardTaskLane,
  boardTaskPriority,
  openNeeds,
  sortBoardTasks,
  taskExecutor,
  taskMatchesFilter,
  tasksById,
  unknownNeeds,
} from "./tasks";

function task(task: string, state: TaskState, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task,
    group: "board1",
    root_message: `m-${task}`,
    thread: `m-${task}`,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state,
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: task,
    ...overrides,
  };
}

describe("a Board Task's lane", () => {
  it("maps every lifecycle state to one reading lane", () => {
    expect(
      (
        [
          "draft",
          "waiting",
          "ready",
          "claimed",
          "blocked",
          "failed",
          "completed",
          "canceled",
        ] as const
      ).map(boardTaskLane),
    ).toEqual(["todo", "todo", "todo", "doing", "attention", "attention", "done", "canceled"]);
  });
});

describe("the Board Task filter", () => {
  const rows = [
    task("t1", "ready", { tags: ["design", "launch"], assignee: "b1" }),
    task("t2", "claimed", { tags: ["launch"], assignee: null, claimed_by: "b2" }),
  ];

  it("matches any chosen label and the assigned Bot, not the current claimant", () => {
    expect(
      rows.filter((row) => taskMatchesFilter(row, { tags: ["design"], assignee: null })),
    ).toEqual([rows[0]]);
    // t2 is unassigned although another Bot works it now.
    expect(rows.filter((row) => taskMatchesFilter(row, { tags: [], assignee: "" }))).toEqual([
      rows[1],
    ]);
    expect(rows.filter((row) => taskMatchesFilter(row, { tags: [], assignee: "b1" }))).toEqual([
      rows[0],
    ]);
    expect(
      rows.filter((row) => taskMatchesFilter(row, { tags: ["launch"], assignee: "b1" })),
    ).toEqual([rows[0]]);
  });
});

describe("a Board Task's dependencies", () => {
  it("waits on every unfinished prerequisite and counts the ones it cannot read", () => {
    const prerequisite = task("t1", "waiting");
    const done = task("t2", "completed");
    const waiting = task("t3", "waiting", { needs: ["t1", "t2", "gone"] });
    const byTask = tasksById([prerequisite, done, waiting]);

    expect(openNeeds(waiting, byTask).map((row) => row.task)).toEqual(["t1"]);
    expect(unknownNeeds(waiting, byTask)).toBe(1);
    expect(openNeeds(done, byTask)).toEqual([]);
  });

  it("names the Bot working the Task before the assigned one", () => {
    expect(taskExecutor({ claimed_by: "b2", assignee: "b1" })).toBe("b2");
    expect(taskExecutor({ claimed_by: null, assignee: "b1" })).toBe("b1");
    expect(taskExecutor({ claimed_by: null, assignee: null })).toBeNull();
  });
});

describe("the order cards read in inside their lanes", () => {
  it("puts claimable work before waiting work and requests before failures and other blocks", () => {
    const waiting = task("t1", "waiting");
    const ready = task("t2", "ready");
    const blocked = task("t3", "blocked");
    const failed = task("t4", "failed");
    const asked = task("t5", "blocked");
    const claimed = task("t6", "claimed");
    const done = task("t7", "completed");
    const rows = [waiting, ready, blocked, failed, asked, claimed, done];
    const ordered = sortBoardTasks(rows, (row) => (row.task === "t5" ? 2 : 0));

    // To start: ready before waiting. Needs attention: own request first, then
    // failed, then the remaining blocked work. Other lanes keep their order.
    const inLane = (lane: string) =>
      ordered.filter((row) => boardTaskLane(row.state) === lane).map((row) => row.task);
    expect(inLane("todo")).toEqual(["t2", "t1"]);
    expect(inLane("attention")).toEqual(["t5", "t4", "t3"]);
    expect(inLane("doing")).toEqual(["t6"]);
    expect(inLane("done")).toEqual(["t7"]);
    expect(boardTaskPriority(task("t8", "ready"))).toBeLessThan(
      boardTaskPriority(task("t9", "waiting")),
    );
    expect(boardTaskPriority(task("t10", "blocked"), 1)).toBeLessThan(
      boardTaskPriority(task("t11", "failed")),
    );
  });

  it("surfaces active Draft discussions ahead of Ready and parked Drafts in Backlog", () => {
    const parked = task("t1", "draft");
    const waiting = task("t2", "waiting");
    const ready = task("t3", "ready");
    const aligning = task("t4", "draft");
    const ordered = sortBoardTasks(
      [parked, waiting, ready, aligning],
      () => 0,
      (row) => row.task === "t4",
    );
    expect(ordered.map((row) => row.task)).toEqual(["t4", "t3", "t1", "t2"]);
  });

  it("keeps the caller's order when priorities tie", () => {
    const rows = [
      task("t1", "blocked"),
      task("t2", "failed"),
      task("t3", "blocked"),
      task("t4", "failed"),
    ];
    expect(sortBoardTasks(rows).map((row) => row.task)).toEqual(["t2", "t4", "t1", "t3"]);
  });
});
