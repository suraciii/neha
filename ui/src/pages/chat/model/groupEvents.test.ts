import { describe, expect, it, vi } from "vitest";
import type { Group, RecordEvent } from "@/shared/api";
import { applyGroupBoardEvent, type GroupEventHost } from "./groupEvents";

function group(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
  };
}

function host(initial: Group[], active = initial[0] ?? null) {
  let groups = initial;
  let activeGroup = active;
  const write = vi.fn((next: Group[], nextActive?: Group) => {
    groups = next;
    if (nextActive !== undefined) activeGroup = nextActive;
  });
  const refreshGroups = vi.fn();
  const boardChanged = vi.fn();
  const stub: GroupEventHost = {
    read: () => ({ groups, activeGroup }),
    write,
    refreshGroups,
    forgetGroup: vi.fn(),
    backToList: vi.fn(),
    retireActiveChat: vi.fn(),
    accountId: () => "u1",
    taskChanged: vi.fn(),
    boardChanged,
  };
  return { host: stub, write, refreshGroups, boardChanged, active: () => activeGroup };
}

function canvasEvent(data: Record<string, unknown>): RecordEvent {
  return {
    seq: "7",
    kind: "neha.group.canvas_saved",
    version: 1,
    at: "2026-01-02T09:00:00.000Z",
    author: { kind: "user", id: "u2" },
    data,
  } as unknown as RecordEvent;
}

function updatedEvent(data: Record<string, unknown>): RecordEvent {
  return {
    seq: "8",
    kind: "neha.group.updated",
    version: 1,
    at: "2026-01-02T10:00:00.000Z",
    author: { kind: "user", id: "u1" },
    data,
  } as unknown as RecordEvent;
}

function createdEvent(data: Record<string, unknown>): RecordEvent {
  return {
    seq: "9",
    kind: "neha.group.created",
    version: 1,
    at: "2026-01-02T11:00:00.000Z",
    author: { kind: "user", id: "u1" },
    data,
  } as unknown as RecordEvent;
}

describe("Group Canvas events", () => {
  it("updates the matching Group and the active Group from a save", () => {
    const initial = group();
    const world = host([initial]);
    const taken = applyGroupBoardEvent(
      world.host,
      canvasEvent({ group: "g1", revision: 3, content: "# Plan" }),
    );
    expect(taken).toBe(true);
    expect(world.write).toHaveBeenCalledTimes(1);
    const [groups, active] = world.write.mock.calls[0]!;
    expect(groups[0]?.canvas).toEqual({
      revision: 3,
      content: "# Plan",
      updated_at: "2026-01-02T09:00:00.000Z",
      updated_by: { kind: "user", id: "u2" },
    });
    expect(active?.canvas?.revision).toBe(3);
    expect(active?.canvas_present).toBe(true);
    expect(world.refreshGroups).not.toHaveBeenCalled();
  });

  it("marks a cleared Canvas absent while keeping its revision", () => {
    const world = host([
      {
        ...group(),
        canvas: {
          revision: 2,
          content: "# Old",
          updated_at: "2026-01-02T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
        canvas_present: true,
      },
    ]);
    const taken = applyGroupBoardEvent(
      world.host,
      canvasEvent({ group: "g1", revision: 3, content: "" }),
    );
    expect(taken).toBe(true);
    const [groups, active] = world.write.mock.calls[0]!;
    expect(groups[0]?.canvas?.revision).toBe(3);
    expect(groups[0]?.canvas?.content).toBe("");
    expect(groups[0]?.canvas_present).toBe(false);
    expect(active?.canvas_present).toBe(false);
  });

  it("re-reads the roster when the saved Group is unknown", () => {
    const world = host([group()]);
    const taken = applyGroupBoardEvent(
      world.host,
      canvasEvent({ group: "g2", revision: 1, content: "hello" }),
    );
    expect(taken).toBe(true);
    expect(world.refreshGroups).toHaveBeenCalled();
    expect(world.write).not.toHaveBeenCalled();
  });
});

describe("Group update events", () => {
  it("renames the roster row and the open Group in place", () => {
    const world = host([group()]);
    const taken = applyGroupBoardEvent(
      world.host,
      updatedEvent({ group: "g1", name: "Launch crew" }),
    );
    expect(taken).toBe(true);
    const [groups, active] = world.write.mock.calls[0]!;
    expect(groups[0]?.name).toBe("Launch crew");
    expect(active?.name).toBe("Launch crew");
    // A rename does not change who may read the Group, so no read follows.
    expect(world.refreshGroups).not.toHaveBeenCalled();
  });

  it("sets and clears the description in place", () => {
    const world = host([group()]);
    applyGroupBoardEvent(
      world.host,
      updatedEvent({ group: "g1", description: "Ships the launch." }),
    );
    expect(world.write.mock.calls[0]![0][0]?.description).toBe("Ships the launch.");

    applyGroupBoardEvent(world.host, updatedEvent({ group: "g1", clear_description: true }));
    expect(world.write.mock.calls[1]![0][0]?.description).toBeNull();
    expect(world.write.mock.calls[1]![1]?.description).toBeNull();
  });
});

describe("Group creation events", () => {
  it("keeps the new Group's description in the optimistic fold", () => {
    const world = host([], null);
    const taken = applyGroupBoardEvent(
      world.host,
      createdEvent({
        group: "g2",
        owner: "u1",
        name: "Launch crew",
        description: "Ships the launch.",
      }),
    );
    expect(taken).toBe(true);
    const written = world.write.mock.calls[0]?.[0] ?? [];
    expect(written).toHaveLength(1);
    expect(written[0]?.name).toBe("Launch crew");
    expect(written[0]?.description).toBe("Ships the launch.");
    // The full roster read replaces the optimistic row, so it still follows.
    expect(world.refreshGroups).toHaveBeenCalled();
  });
});

describe("Thread archive events", () => {
  it("refreshes the roster, task lists, and boards without guessing has_archived_tasks", () => {
    const world = host([group()]);
    const event = {
      seq: "10",
      kind: "neha.thread.archived",
      version: 1,
      at: "2026-01-02T12:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { chat: "g1", thread: "t1", archived: true },
    } as unknown as RecordEvent;
    expect(applyGroupBoardEvent(world.host, event)).toBe(true);
    expect(world.host.taskChanged).toHaveBeenCalledTimes(1);
    expect(world.host.refreshGroups).toHaveBeenCalledTimes(1);
    expect(world.host.boardChanged).toHaveBeenCalledTimes(1);
    expect(world.write).not.toHaveBeenCalled();
    expect(world.host.read().groups[0]?.has_archived_tasks).toBeUndefined();
  });
});
