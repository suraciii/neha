import { describe, expect, it } from "vitest";
import type { Account, BoardView, Group, TaskState, TaskView } from "@/shared/api";
import { taskPermissions } from "./taskPermissions";

const owner = { id: "u1", display_name: "Ada", is_admin: false, role: "member" } as Account;
const reader = { id: "u2", display_name: "Ben", is_admin: false, role: "member" } as Account;

function task(state: TaskState, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: "t1",
    group: "board1",
    root_message: "m1",
    thread: "m1",
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state,
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: "1",
    ...overrides,
  };
}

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
    name: "Team",
    created: "2026-01-01T00:00:00.000Z",
    members: [],
    status: "idle",
    active_runs: [],
    ...overrides,
  } as Group;
}

describe("Task completion and state permissions", () => {
  it("allows a manager to complete every non-terminal Task state", () => {
    for (const state of [
      "draft",
      "waiting",
      "ready",
      "claimed",
      "in_progress",
      "blocked",
      "failed",
    ] as const) {
      const permissions = taskPermissions({
        kind: "board",
        board: board(),
        task: task(state),
        account: owner,
      });
      expect(permissions.canComplete, state).toBe(true);
      expect(permissions.canSetState, state).toBe(true);
    }
  });

  it("refuses completion for completed, canceled, archived, and read-only Tasks", () => {
    for (const state of ["completed", "canceled"] as const) {
      expect(
        taskPermissions({ kind: "board", board: board(), task: task(state), account: owner })
          .canComplete,
        state,
      ).toBe(false);
    }
    expect(
      taskPermissions({
        kind: "board",
        board: board({ archived: true }),
        task: task("in_progress"),
        account: owner,
      }).canComplete,
    ).toBe(false);
    expect(
      taskPermissions({
        kind: "board",
        board: board({ members: [{ member: { kind: "user", id: "u2" }, role: "read" }] }),
        task: task("in_progress"),
        account: reader,
      }).canComplete,
    ).toBe(false);
  });

  it("covers in_progress in Group Tasks and keeps stop authority for a live Run", () => {
    const inProgress = taskPermissions({
      kind: "group",
      group: group(),
      task: task("in_progress", { group: "g1" }),
      account: owner,
    });
    expect(inProgress.canSetState).toBe(true);
    expect(inProgress.canComplete).toBe(true);
    expect(inProgress.canStop).toBe(false);

    const running = taskPermissions({
      kind: "group",
      group: group(),
      task: task("in_progress", { group: "g1", active_run: "r1" }),
      account: owner,
    });
    expect(running.canStop).toBe(true);
    expect(running.canComplete).toBe(true);
  });
});
