import { describe, expect, it, vi } from "vitest";
import type {
  Account,
  BoardView,
  Commands,
  Group,
  TaskState,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import {
  dependentCounts,
  loadEveryTask,
  overviewTargetBoards,
  scopeBoards,
  taskSource,
  taskTitlesFromThreads,
} from "./allTasks";

const account: Account = {
  id: "u1",
  display_name: "Ada",
  is_admin: false,
  role: "member",
};

function board(id: string, overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: id,
    owner: "u1",
    name: `Board ${id}`,
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    ...overrides,
  };
}

function group(id: string, name: string): Group {
  return {
    id,
    owner: "u1",
    name,
    created: "2026-01-01T00:00:00.000Z",
    members: [],
    status: "idle",
    active_runs: [],
  } as Group;
}

function task(
  id: string,
  groupId: string,
  state: TaskState = "ready",
  overrides: Partial<TaskView> = {},
): TaskView {
  return {
    task: id,
    group: groupId,
    root_message: `m-${id}`,
    thread: `m-${id}`,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state,
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: id,
    ...overrides,
  };
}

describe("reading every Task page", () => {
  it("walks after_task pages until a short page and drops repeated Tasks", async () => {
    const command = vi.fn(async (_name: string, args: { after_task?: string }) => {
      if (args.after_task === undefined) return [task("t1", "b1"), task("t2", "b1")];
      if (args.after_task === "t2") return [task("t2", "b1"), task("t3", "b1")];
      return [task("t4", "b1")];
    });
    const page = await loadEveryTask({ command } as unknown as Pick<Commands, "command">, 2);
    expect(page.complete).toBe(true);
    expect(page.tasks.map((row) => row.task)).toEqual(["t1", "t2", "t3", "t4"]);
    expect(command.mock.calls.map(([, args]) => args)).toEqual([
      { limit: 2 },
      { limit: 2, after_task: "t2" },
      { limit: 2, after_task: "t3" },
    ]);
  });

  it("reads one more page after a full page and stops on the empty answer", async () => {
    const command = vi.fn(async (_name: string, args: { after_task?: string }) =>
      args.after_task === undefined ? [task("t1", "b1"), task("t2", "b1")] : [],
    );
    const page = await loadEveryTask({ command } as unknown as Pick<Commands, "command">, 2);
    expect(page.complete).toBe(true);
    expect(page.tasks.map((row) => row.task)).toEqual(["t1", "t2"]);
    expect(command).toHaveBeenCalledTimes(2);
  });

  it("stops when a cursor stops moving and reports the read as partial", async () => {
    const command = vi.fn(async () => [task("t1", "b1"), task("t2", "b1")]);
    const page = await loadEveryTask({ command } as unknown as Pick<Commands, "command">, 2);
    expect(page.complete).toBe(false);
    expect(page.tasks.map((row) => row.task)).toEqual(["t1", "t2"]);
    expect(command).toHaveBeenCalledTimes(2);
  });

  it("caps the number of pages and reports the loaded Tasks as partial", async () => {
    const command = vi.fn(async (_name: string, args: { after_task?: string }) =>
      args.after_task === undefined ? [task("t1", "b1")] : [task("t2", "b1")],
    );
    const page = await loadEveryTask({ command } as unknown as Pick<Commands, "command">, 1, 2);
    expect(page.complete).toBe(false);
    expect(page.tasks.map((row) => row.task)).toEqual(["t1", "t2"]);
    expect(command).toHaveBeenCalledTimes(2);
  });

  it("passes a failed page up instead of pretending the list ended", async () => {
    const command = vi.fn(async () => {
      throw new Error("offline");
    });
    await expect(
      loadEveryTask({ command } as unknown as Pick<Commands, "command">),
    ).rejects.toThrow("offline");
  });
});

describe("naming an overview Task's source", () => {
  const active = board("b1", { name: "Launch" });
  const archived = board("b2", { name: "Old launch" });
  const design = group("g1", "Design");

  it("names an active or archived Board and a Group from the readable lists", () => {
    expect(taskSource(task("t1", "b1"), [active], [archived], [design])).toEqual({
      icon: "kanban",
      label: "Launch",
    });
    expect(taskSource(task("t2", "b2"), [active], [archived], [design])).toEqual({
      icon: "kanban",
      label: "Old launch",
    });
    expect(taskSource(task("t3", "g1"), [active], [archived], [design])).toEqual({
      icon: "users",
      label: "Design",
    });
  });

  it("keeps an unknown source unnamed and gives a Board precedence over a Group", () => {
    expect(taskSource(task("t4", "gone"), [active], [archived], [design])).toBeNull();
    expect(
      taskSource(task("t5", "g1"), [board("g1", { name: "Board wins" })], [], [design]),
    ).toEqual({ icon: "kanban", label: "Board wins" });
  });
});

describe("the Boards the overview may target or switch to", () => {
  it("offers only active standalone Boards the Account may post to", () => {
    const rows = [
      board("mine", { name: "Mine" }),
      board("archived", { archived: true }),
      board("legacy", { standalone: false }),
      board("read", {
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
      }),
      board("public", {
        owner: "u2",
        everyone: "post",
      }),
    ];
    expect(overviewTargetBoards(rows, account).map((row) => row.board)).toEqual(["mine", "public"]);
    expect(scopeBoards(rows).map((row) => row.board)).toEqual(["mine", "read", "public"]);
  });
});

describe("counting waiting dependents and Thread titles", () => {
  it("counts unfinished Tasks waiting on a Task only inside the same container", () => {
    const tasks = [
      task("t1", "b1"),
      task("t2", "b1", "blocked", { needs: ["t1"] }),
      task("t3", "b1", "waiting", { needs: ["t1", "t2"] }),
      task("t4", "b1", "canceled", { needs: ["t1"] }),
      task("t5", "b1", "completed", { needs: ["t1"] }),
      task("t6", "b1", "waiting", { needs: ["gone"] }),
      task("t7", "g1", "blocked", { needs: ["t1"] }),
    ];
    expect(dependentCounts(tasks)).toEqual({ t1: 2, t2: 1 });
  });

  it("keeps Thread previews by Thread id and skips a blank preview", () => {
    const summaries = [
      {
        thread: { id: "m1", preview: "  Prep **launch**\nmore" },
        status: "idle",
      },
      { thread: { id: "m2", preview: "   " }, status: "idle" },
    ] as unknown as ThreadSummary[];
    expect(taskTitlesFromThreads(summaries)).toEqual({ m1: "Prep launch more" });
  });
});
