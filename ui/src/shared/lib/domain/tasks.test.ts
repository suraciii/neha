import { describe, expect, it } from "vitest";

import type { Bot, Group, TaskState, TaskView } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import {
  boardTaskLane,
  boardTaskPriority,
  cleanTaskTitleText,
  deriveTaskLiveActivity,
  groupThreadRunSignals,
  isLiveInfoNotRunning,
  isTaskUnattended,
  NOT_RUNNING_GRACE_MS,
  openNeeds,
  planPlainGroupReady,
  resolveTaskLiveInfo,
  sortBoardTasks,
  taskDisplayTitle,
  taskExecutor,
  taskFilterActive,
  taskFilterCount,
  taskMatchesFilter,
  taskStalledAge,
  taskStateLabelKey,
  taskStateTone,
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

describe("taskDisplayTitle", () => {
  it("uses the Owner/Admin quota wording for a failure preview", () => {
    setLocale("zh-CN");
    try {
      const raw =
        "I could not answer: your monthly Space Model spending limit is reached ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model";
      const known = task("t1", "ready");
      expect(taskDisplayTitle(known, { "m-t1": raw }, "")).toBe(
        t("chat.failure.quota.member_limit"),
      );
      expect(taskDisplayTitle(known, { "m-t1": raw }, "", true)).toBe(
        t("chat.failure.quota.member_limit_admin"),
      );
    } finally {
      setLocale("en-US");
    }
  });
});

describe("a Board Task's lane", () => {
  it("maps every lifecycle state to one reading lane", () => {
    expect(
      (
        [
          "draft",
          "waiting",
          "ready",
          "claimed",
          "in_progress",
          "blocked",
          "paused",
          "failed",
          "completed",
          "canceled",
        ] as const
      ).map(boardTaskLane),
    ).toEqual([
      "todo",
      "todo",
      "todo",
      "doing",
      "doing",
      "attention",
      "attention",
      "attention",
      "done",
      "canceled",
    ]);
  });

  it("shares one label key and tone table across every Task surface", () => {
    expect(taskStateLabelKey("claimed")).toBe("task.state.claimed");
    expect(taskStateLabelKey("in_progress")).toBe("task.state.in_progress");
    expect(taskStateLabelKey("blocked")).toBe("task.state.blocked");
    expect(taskStateLabelKey("waiting")).toBe("task.state.waiting");
    expect(taskStateTone("blocked")).toBe("danger");
    expect(taskStateTone("failed")).toBe("danger");
    expect(taskStateTone("completed")).toBe("success");
    expect(taskStateTone("paused")).toBe("warning");
    for (const state of [
      "draft",
      "waiting",
      "ready",
      "claimed",
      "in_progress",
      "canceled",
    ] as const) {
      expect(taskStateTone(state)).toBe("neutral");
    }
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

describe("cleanTaskTitleText", () => {
  it("strips control characters and @mention tokens while preserving emails", () => {
    expect(cleanTaskTitleText("\u001b[31mFix\u0007 bug")).toBe("[31mFix bug");
    expect(cleanTaskTitleText("@")).toBe("");
    expect(cleanTaskTitleText("@@Scout")).toBe("");
    expect(cleanTaskTitleText("@foo@bar")).toBe("");
    expect(cleanTaskTitleText("Email alice@example.com about launch")).toBe(
      "Email alice@example.com about launch",
    );
    expect(cleanTaskTitleText("@Scout @Ada ship it")).toBe("ship it");
  });

  it("clips by 80 Unicode code points without splitting surrogate pairs and falls back across lines", () => {
    const emojis = "🚀".repeat(85);
    const clipped = cleanTaskTitleText(emojis);
    expect([...clipped]).toHaveLength(80);
    expect(clipped).toBe("🚀".repeat(80));
    expect(cleanTaskTitleText("@Scout\n\u0007\u001b\n@@Quill\nShip release notes")).toBe(
      "Ship release notes",
    );
  });
});

describe("planPlainGroupReady", () => {
  const bot = (id: string): Bot =>
    ({
      id,
      name: id,
      owner: "u1",
    }) as Bot;

  const group = (botIds: string[], overrides: Partial<Group> = {}): Group =>
    ({
      id: "g1",
      name: "Team",
      owner: "u1",
      board_id: null,
      members: botIds.map((id) => ({
        member: { kind: "bot" as const, id },
        role: "post" as const,
      })),
      everyone: null,
      active_runs: [],
      ...overrides,
    }) as Group;

  it("handles board-backed groups, assigned tasks, and 0/1/2+ bot plain groups", () => {
    const bots = [bot("b1"), bot("b2")];
    expect(
      planPlainGroupReady(group(["b1", "b2"], { board_id: "board1" }), task("t1", "draft"), bots),
    ).toEqual({ kind: "ready" });
    expect(
      planPlainGroupReady(group(["b1", "b2"]), task("t1", "draft", { assignee: "b1" }), bots),
    ).toEqual({ kind: "ready" });
    expect(planPlainGroupReady(group([]), task("t1", "draft"), bots)).toEqual({
      kind: "no_assignee",
    });
    expect(planPlainGroupReady(group(["b1"]), task("t1", "draft"), bots)).toEqual({
      kind: "assign_sole",
      botId: "b1",
    });
    expect(planPlainGroupReady(group(["b1", "b2"]), task("t1", "draft"), bots)).toEqual({
      kind: "pick_assignee",
    });
  });
});

describe("task live activity projection", () => {
  it("enforces waiting > running > failed > idle priority", () => {
    expect(
      deriveTaskLiveActivity({
        waiting: true,
        activeRun: true,
        threadStatus: "failed",
        runningProcesses: 2,
      }),
    ).toBe("waiting");
    expect(
      deriveTaskLiveActivity({
        threadStatus: "failed",
        runningProcesses: 1,
      }),
    ).toBe("running");
    expect(
      deriveTaskLiveActivity({
        background: [{ subagent: "s1", title: "Sub", status: "queued", run: "r1" }],
      }),
    ).toBe("running");
    expect(
      deriveTaskLiveActivity({
        background: [{ subagent: "s2", title: "Sub", status: "waiting", run: "r2" }],
      }),
    ).toBe("waiting");
    expect(deriveTaskLiveActivity({ threadStatus: "failed" })).toBe("failed");
    expect(deriveTaskLiveActivity({ threadStatus: "idle" })).toBe("idle");
    expect(deriveTaskLiveActivity({ nextWakeAt: "2027-01-01T10:00:00.000Z" })).toBe("running");
    expect(
      deriveTaskLiveActivity({
        threadStatus: "failed",
        nextWakeAt: "2027-01-01T10:00:00.000Z",
      }),
    ).toBe("running");
  });

  it("keeps a pending deferred wake running through resolveTaskLiveInfo", () => {
    const row = task("t-wake", "in_progress");
    const summary = {
      thread: {
        id: "t-wake",
        chat: "g1",
        author: { kind: "user" as const, id: "u1" },
        preview: "Wake later",
        created: "2026-01-01T09:00:00.000Z",
        created_seq: "1",
        reply_count: 0,
        participants: [{ kind: "user" as const, id: "u1" }],
        last_activity: "2026-01-01T09:00:00.000Z",
        last_activity_seq: "1",
      },
      status: "idle" as const,
      background: [],
      next_wake_at: "2027-01-01T10:00:00.000Z",
    };
    const resolved = resolveTaskLiveInfo({
      task: row,
      summary,
      waiting: false,
      runningProcesses: 0,
      liveSourcesReady: true,
    });
    expect(resolved).toEqual({
      activity: "running",
      lastActivity: "2026-01-01T09:00:00.000Z",
    });
    expect(isLiveInfoNotRunning(row, resolved)).toBe(false);
  });

  it("applies the ten-minute grace to idle Tasks while failures are immediate", () => {
    const row = task("t-idle", "in_progress");
    const now = Date.parse("2027-01-01T10:00:00.000Z");
    const lastActivity = "2027-01-01T09:50:00.000Z";
    expect(
      isLiveInfoNotRunning(
        row,
        { activity: "idle", lastActivity: "2027-01-01T09:50:00.001Z" },
        now,
      ),
    ).toBe(false);
    expect(isLiveInfoNotRunning(row, { activity: "idle", lastActivity }, now)).toBe(true);
    expect(
      isLiveInfoNotRunning(
        row,
        { activity: "idle", lastActivity: "2027-01-01T09:59:00.000Z" },
        now,
      ),
    ).toBe(false);
    expect(isLiveInfoNotRunning(row, { activity: "failed" }, now)).toBe(true);
    expect(isLiveInfoNotRunning(row, { activity: "running", lastActivity }, now)).toBe(false);
    expect(isLiveInfoNotRunning(row, { activity: "idle" }, now)).toBe(true);
    expect(NOT_RUNNING_GRACE_MS).toBe(600_000);
  });

  it("formats compact relative ages in both languages", () => {
    const now = Date.parse("2027-01-01T10:00:00.000Z");
    const age = (minutesAgo: number, language: "zh-CN" | "en-US") =>
      taskStalledAge(new Date(now - minutesAgo * 60_000).toISOString(), now, language);
    const ago = (ms: number, language: "zh-CN" | "en-US") =>
      taskStalledAge(new Date(now - ms).toISOString(), now, language);
    expect(age(40, "zh-CN")).toBe("40分钟前");
    expect(age(120, "zh-CN")).toBe("2小时前");
    expect(age(2 * 24 * 60, "zh-CN")).toBe("2天前");
    expect(age(40, "en-US")).toBe("40m ago");
    expect(age(120, "en-US")).toBe("2h ago");
    expect(age(2 * 24 * 60, "en-US")).toBe("2d ago");
    expect(taskStalledAge(null, now, "en-US")).toBe("");
    expect(taskStalledAge("not-a-date", now, "zh-CN")).toBe("");
    expect(taskStalledAge("not-a-date", now, "en-US")).toBe("");
    expect(ago(59 * 60_000 + 59_000, "zh-CN")).toBe("59分钟前");
    expect(ago(60 * 60_000, "zh-CN")).toBe("1小时前");
    expect(ago(23 * 3_600_000 + 59 * 60_000, "zh-CN")).toBe("23小时前");
    expect(ago(24 * 3_600_000, "zh-CN")).toBe("1天前");
    expect(ago(59 * 60_000 + 59_000, "en-US")).toBe("59m ago");
    expect(ago(60 * 60_000, "en-US")).toBe("1h ago");
    expect(ago(23 * 3_600_000 + 59 * 60_000, "en-US")).toBe("23h ago");
    expect(ago(24 * 3_600_000, "en-US")).toBe("1d ago");
  });

  it("holds idle status while live sources are still loading and surfaces running immediately", () => {
    const idleTask = task("t-idle", "in_progress");
    const runTask = task("t-run", "in_progress", { active_run: "r1" });
    expect(
      resolveTaskLiveInfo({
        task: idleTask,
        waiting: false,
        runningProcesses: 0,
        liveSourcesReady: false,
      }),
    ).toBeNull();
    expect(
      resolveTaskLiveInfo({
        task: runTask,
        waiting: false,
        runningProcesses: 0,
        liveSourcesReady: false,
      }),
    ).toEqual({ activity: "running" });
    const resolved = resolveTaskLiveInfo({
      task: idleTask,
      waiting: false,
      runningProcesses: 0,
      liveSourcesReady: true,
    });
    expect(resolved).toEqual({ activity: "idle" });
    expect(isLiveInfoNotRunning(idleTask, resolved)).toBe(true);
    expect(isLiveInfoNotRunning(task("t-ready", "ready"), resolved)).toBe(false);
  });

  it("filters unattended active Tasks with notRunning", () => {
    const idle = task("t1", "in_progress");
    const active = task("t2", "in_progress", { active_run: "r1" });
    const done = task("t3", "completed");
    expect(isTaskUnattended(idle)).toBe(true);
    expect(isTaskUnattended(active)).toBe(false);
    expect(isTaskUnattended(done)).toBe(false);

    const filter = { tags: [], assignee: null, notRunning: true };
    expect(taskFilterActive(filter)).toBe(true);
    expect(taskFilterCount(filter)).toBe(1);
    expect(taskMatchesFilter(idle, filter)).toBe(true);
    expect(taskMatchesFilter(active, filter)).toBe(false);
    expect(taskMatchesFilter(done, filter)).toBe(false);
    expect(taskMatchesFilter(idle, filter, () => false)).toBe(false);
  });

  it("partitions group.active_runs into waiting and running signals per Thread", () => {
    const group = {
      active_runs: [
        { run: "r1", bot: "b1", thread_id: "t1", status: "waiting" as const },
        { run: "r2", bot: "b2", thread_id: "t2", status: "queued" as const },
        { run: "r3", bot: "b3", thread_id: "t3", status: "failed" as const },
      ],
    };
    expect(groupThreadRunSignals(group, ["t1"])).toEqual({ waiting: true, running: false });
    expect(groupThreadRunSignals(group, ["t2"])).toEqual({ waiting: false, running: true });
    expect(groupThreadRunSignals(group, ["t3"])).toEqual({ waiting: false, running: false });
    expect(
      resolveTaskLiveInfo({
        task: task("t1", "in_progress"),
        waiting: false,
        groupWaitingRun: true,
        runningProcesses: 0,
        liveSourcesReady: false,
      }),
    ).toEqual({ activity: "waiting" });
  });

  it("returns null when connectionUncertain so offline active Tasks never claim idle or running", () => {
    const idleTask = task("t-idle", "in_progress");
    const runTask = task("t-run", "in_progress", { active_run: "r1" });

    const offlineIdle = resolveTaskLiveInfo({
      task: idleTask,
      waiting: false,
      runningProcesses: 0,
      liveSourcesReady: true,
      connectionUncertain: true,
    });
    expect(offlineIdle).toBeNull();
    expect(isLiveInfoNotRunning(idleTask, offlineIdle)).toBe(false);

    expect(
      resolveTaskLiveInfo({
        task: runTask,
        waiting: true,
        groupActiveRun: true,
        runningProcesses: 2,
        liveSourcesReady: true,
        connectionUncertain: true,
      }),
    ).toBeNull();
  });
});
