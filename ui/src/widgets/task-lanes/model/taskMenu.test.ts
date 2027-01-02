import { describe, expect, it } from "vitest";
import type { TaskPermissions } from "@/shared/lib/domain";
import {
  taskMenuActionCount,
  taskMenuGroups,
  taskMenuShortcut,
  taskMenuVisibleActions,
} from "./taskMenu";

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

const base = {
  permissions: owner,
  state: "claimed" as const,
  canOpen: false,
  canEdit: true,
  hasSource: false,
  canReadHistory: true,
  hasCoding: false,
};

describe("taskMenu", () => {
  it("orders state commands, context, and the danger group, and counts visible items", () => {
    const groups = taskMenuGroups({ ...base, hasCoding: true });
    expect(groups).toEqual({
      primary: ["copyLink", "complete", "stop"],
      secondary: ["edit", "history", "coding"],
      danger: ["cancel"],
    });
    expect(taskMenuVisibleActions({ ...base, hasCoding: true })).toEqual([
      "copyLink",
      "complete",
      "stop",
      "edit",
      "history",
      "coding",
      "cancel",
    ]);
    expect(taskMenuActionCount({ ...base, hasCoding: true })).toBe(7);
  });

  it("keeps host open and source entries in the context group without double counting", () => {
    expect(
      taskMenuVisibleActions({ ...base, canOpen: true, hasSource: true, hasCoding: false }),
    ).toEqual(["copyLink", "complete", "stop", "open", "source", "edit", "history", "cancel"]);
    expect(taskMenuActionCount({ ...base, canOpen: true, hasSource: true })).toBe(8);
  });

  it("adds Start only for Draft and Paused and Retry/Reopen only through canReopen", () => {
    expect(taskMenuGroups({ ...base, state: "draft" }).primary).toEqual([
      "copyLink",
      "complete",
      "set-ready",
      "stop",
    ]);
    expect(taskMenuGroups({ ...base, state: "paused" }).primary).toEqual([
      "copyLink",
      "complete",
      "set-ready",
      "stop",
    ]);
    expect(taskMenuGroups({ ...base, state: "in_progress" }).primary).toEqual([
      "copyLink",
      "complete",
      "stop",
    ]);
    expect(taskMenuGroups({ ...base, state: "failed" }).primary).toEqual([
      "copyLink",
      "complete",
      "retry",
      "stop",
    ]);
    expect(
      taskMenuGroups({
        ...base,
        permissions: { ...owner, canComplete: false, canStop: false },
        state: "completed",
      }).primary,
    ).toEqual(["copyLink", "reopen"]);
    expect(taskMenuGroups({ ...base, permissions: reader, state: "failed" }).primary).toEqual([
      "copyLink",
    ]);
  });

  it("offers History for a readable Task even without write permission", () => {
    const groups = taskMenuGroups({
      ...base,
      permissions: reader,
      state: "in_progress",
      canEdit: false,
    });
    expect(groups).toEqual({
      primary: ["copyLink"],
      secondary: ["history"],
      danger: [],
    });
    expect(taskMenuActionCount({ ...base, permissions: reader, state: "in_progress" })).toBe(2);
  });

  it("derives the conditional row shortcut from the same permissions", () => {
    expect(taskMenuShortcut(owner, "failed")).toBe("retry");
    expect(taskMenuShortcut(owner, "draft")).toBe("start");
    expect(taskMenuShortcut(owner, "paused")).toBe("start");
    expect(taskMenuShortcut(owner, "blocked")).toBeNull();
    expect(taskMenuShortcut(reader, "failed")).toBeNull();
    expect(taskMenuShortcut(reader, "draft")).toBeNull();
    expect(taskMenuShortcut(reader, "paused")).toBeNull();
    expect(taskMenuShortcut(null, "draft")).toBeNull();
  });
});
