import { describe, expect, it } from "vitest";
import type { TaskView } from "@/shared/api";
import type { TaskPermissions } from "@/shared/lib/domain";
import { threadTaskPresentation } from "./threadTaskPresentation";

function task(overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: "task-1",
    group: "g1",
    root_message: "t1",
    thread: "t1",
    title: "Align rollout",
    owner: "u1",
    assignee: "b1",
    tags: [],
    needs: [],
    state: "in_progress",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "1",
    ...overrides,
  };
}

const owner: TaskPermissions = {
  archived: false,
  soloOwner: false,
  canPost: true,
  canManage: true,
  canManageTask: true,
  canSetState: true,
  canComplete: true,
  canStop: true,
  canCancel: true,
  canReopen: true,
  canArchive: false,
  canUnarchive: false,
};

const reader: TaskPermissions = {
  archived: false,
  soloOwner: false,
  canPost: false,
  canManage: false,
  canManageTask: false,
  canSetState: false,
  canComplete: false,
  canStop: false,
  canCancel: false,
  canReopen: false,
  canArchive: false,
  canUnarchive: false,
};

function present(input: Partial<Parameters<typeof threadTaskPresentation>[0]> = {}) {
  return threadTaskPresentation({
    task: task(),
    working: false,
    mobile: false,
    rootCollapsible: true,
    permissions: owner,
    ...input,
  });
}

describe("threadTaskPresentation", () => {
  it("returns null without a bound Task so the original Thread status logic stays", () => {
    expect(present({ task: null })).toBeNull();
  });

  it("separates same-Thread activity from persisted state without overriding settled states", () => {
    expect(present({ task: task({ state: "in_progress" }) })).toMatchObject({
      placement: "head",
      labelKey: "task.state.in_progress",
      tone: "normal",
    });
    expect(present({ task: task({ state: "in_progress" }), working: true })).toMatchObject({
      placement: "head",
      labelKey: "group.directory.working",
      icon: "play",
    });
    expect(present({ task: task({ state: "claimed" }) })).toMatchObject({
      labelKey: "task.state.claimed",
    });
    expect(present({ task: task({ state: "claimed" }), working: true })).toMatchObject({
      labelKey: "group.directory.working",
      icon: "play",
    });
    expect(present({ task: task({ state: "completed" }), working: true })).toMatchObject({
      labelKey: "task.state.completed",
      icon: "check",
      tone: "quiet",
    });
    expect(present({ task: task({ state: "waiting" }), working: true })).toMatchObject({
      labelKey: "task.state.waiting",
      icon: "clock",
    });
    expect(present({ task: task({ state: "ready" }), working: true })).toMatchObject({
      labelKey: "task.state.ready",
    });
    expect(present({ task: task({ state: "draft" }), working: true })).toMatchObject({
      labelKey: "task.state.draft",
      shortcut: "start",
    });
    expect(present({ task: task({ state: "canceled" }), working: true })).toMatchObject({
      labelKey: "task.state.canceled",
      tone: "quiet",
    });
  });

  it("places status by viewport and origin, keeping abnormal states in one notice", () => {
    expect(present({ mobile: true, rootCollapsible: true })).toMatchObject({
      placement: "rootMeta",
    });
    expect(present({ mobile: true, rootCollapsible: false })).toMatchObject({
      placement: "fallback",
    });
    expect(
      present({ mobile: true, rootCollapsible: false, task: task({ state: "blocked" }) }),
    ).toMatchObject({ placement: "notice", icon: "alert", tone: "danger" });
    expect(
      present({ mobile: true, rootCollapsible: true, task: task({ state: "failed" }) }),
    ).toMatchObject({ placement: "notice" });
    expect(
      present({ mobile: true, rootCollapsible: true, task: task({ state: "draft" }) }),
    ).toMatchObject({ placement: "notice" });
  });

  it("keeps reasons only for failed and blocked, trims them, and omits empty ones", () => {
    expect(
      present({ task: task({ state: "failed", state_reason: "  Preview link expired  " }) }),
    ).toMatchObject({ reason: "Preview link expired", shortcut: "retry" });
    expect(
      present({ task: task({ state: "blocked", state_reason: "Waiting on owner" }) }),
    ).toMatchObject({ reason: "Waiting on owner" });
    expect(present({ task: task({ state: "blocked", state_reason: "   " }) })).not.toHaveProperty(
      "reason",
    );
    expect(
      present({ task: task({ state: "in_progress", state_reason: "Ignored here" }) }),
    ).not.toHaveProperty("reason");
  });

  it("offers Retry and Start only with their permissions", () => {
    expect(present({ task: task({ state: "failed" }), permissions: reader })).not.toHaveProperty(
      "shortcut",
    );
    expect(present({ task: task({ state: "draft" }), permissions: reader })).not.toHaveProperty(
      "shortcut",
    );
    expect(present({ task: task({ state: "failed" }), permissions: null })).not.toHaveProperty(
      "shortcut",
    );
  });
});
