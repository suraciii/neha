import { describe, expect, it } from "vitest";

import type { TaskState, TaskView } from "@/shared/api";
import {
  boardTaskLane,
  openNeeds,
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
      (["waiting", "ready", "claimed", "blocked", "failed", "completed", "canceled"] as const).map(
        boardTaskLane,
      ),
    ).toEqual(["todo", "todo", "doing", "attention", "attention", "done", "canceled"]);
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
