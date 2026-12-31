import { describe, expect, it } from "vitest";
import type { BoardView, FileSummary, TaskView } from "@/shared/api";
import {
  type BoardDetailSnapshotDraft,
  createBoardDetailCache,
  MAX_CACHED_BOARDS,
} from "./boardDetailCache";

function board(id = "board1"): BoardView {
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
  };
}

function task(id: string, group = "board1"): TaskView {
  return {
    task: id,
    group,
    root_message: id,
    thread: id,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state: "ready",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: "1",
  };
}

function file(id: string): FileSummary {
  return { id, chat: "board1", name: `${id}.txt` } as unknown as FileSummary;
}

function draft(
  boardId = "board1",
  overrides: Partial<BoardDetailSnapshotDraft> = {},
): BoardDetailSnapshotDraft {
  return {
    board: board(boardId),
    tasks: [],
    titles: {},
    files: {},
    threadHints: {},
    replyCounts: {},
    ...overrides,
  };
}

describe("the board detail cache", () => {
  it("keeps the most recently used Boards within the LRU bound", () => {
    const cache = createBoardDetailCache({ maxBoards: 2 });
    cache.save("board1", draft("board1", { tasks: [task("t1")] }));
    cache.save("board2", draft("board2", { tasks: [task("t2", "board2")] }));
    expect(cache.get("board1")?.tasks[0]?.task).toBe("t1");
    cache.save("board3", draft("board3"));
    expect(cache.get("board2")).toBeUndefined();
    expect(cache.get("board1")?.tasks[0]?.task).toBe("t1");
    expect(cache.get("board3")?.board.board).toBe("board3");
    expect(cache.size()).toBe(2);
  });

  it("bounds the default cache at twelve Boards", () => {
    const cache = createBoardDetailCache();
    for (let index = 1; index <= MAX_CACHED_BOARDS + 1; index += 1) {
      cache.save(`board${index}`, draft(`board${index}`));
    }
    expect(cache.size()).toBe(MAX_CACHED_BOARDS);
    expect(cache.get("board1")).toBeUndefined();
    expect(cache.get(`board${MAX_CACHED_BOARDS + 1}`)).toBeDefined();
  });

  it("stores the Board, Tasks, titles, Files, hints, and reply counts as copies", () => {
    const cache = createBoardDetailCache();
    const tasks = [task("t1")];
    const titles = { t1: "Ship it" };
    const files = { f1: file("f1") };
    const hints = { t1: { file: "f1", page: true } };
    const counts = { t1: 3 };
    cache.save(
      "board1",
      draft("board1", { tasks, titles, files, threadHints: hints, replyCounts: counts }),
    );
    tasks.push(task("t2"));
    titles.t1 = "Changed";
    const kept = cache.get("board1");
    expect(kept?.tasks.map((entry) => entry.task)).toEqual(["t1"]);
    expect(kept?.titles).toEqual({ t1: "Ship it" });
    expect(kept?.files.f1?.id).toBe("f1");
    expect(kept?.threadHints.t1).toEqual({ file: "f1", page: true });
    expect(kept?.replyCounts.t1).toBe(3);
  });

  it("blocks a late commit after eviction and keeps the monotonic invalidation version", () => {
    const cache = createBoardDetailCache();
    const token = cache.beginFetch("board1");
    expect(cache.invalidationVersion("board1")).toBe(0);
    cache.evict("board1");
    expect(cache.invalidationVersion("board1")).toBe(1);
    expect(cache.commit("board1", token, draft("board1", { tasks: [task("t1")] }))).toBe(false);
    expect(cache.get("board1")).toBeUndefined();

    const fresh = cache.beginFetch("board1");
    expect(fresh.invalidationVersion).toBe(1);
    expect(cache.commit("board1", fresh, draft("board1", { tasks: [task("t2")] }))).toBe(true);
    expect(cache.get("board1")?.tasks[0]?.task).toBe("t2");
  });

  it("rejects a slower older fetch when a newer fetch has started", () => {
    const cache = createBoardDetailCache();
    const older = cache.beginFetch("board1");
    const newer = cache.beginFetch("board1");
    expect(cache.commit("board1", newer, draft("board1", { tasks: [task("t2")] }))).toBe(true);
    expect(cache.commit("board1", older, draft("board1", { tasks: [task("t1")] }))).toBe(false);
    expect(cache.get("board1")?.tasks[0]?.task).toBe("t2");
    expect(cache.get("board1")?.fetchSeq).toBe(newer.fetchSeq);
    expect(cache.fetchSeq("board1")).toBe(newer.fetchSeq);
    expect(cache.isSuperseded(older)).toBe(true);
    expect(cache.isCurrent(older)).toBe(false);
    expect(cache.isInvalidated(older)).toBe(false);
  });

  it("marks a commit dirty when a Board event landed during the fetch", () => {
    const cache = createBoardDetailCache();
    const token = cache.beginFetch("board1");
    cache.markDirty("board1");
    expect(cache.commit("board1", token, draft("board1"))).toBe(true);
    expect(cache.get("board1")?.dirty).toBe(true);
  });

  it("marks cached Boards and in-flight fetches dirty on markAllGapped", () => {
    const cache = createBoardDetailCache();
    cache.save("board1", draft("board1", { tasks: [task("t1")] }));
    const inFlight = cache.beginFetch("board2");

    cache.markAllGapped();
    expect(cache.get("board1")?.dirty).toBe(true);
    expect(cache.commit("board2", inFlight, draft("board2"))).toBe(true);
    expect(cache.get("board2")?.dirty).toBe(true);

    const postGap = cache.beginFetch("board2");
    expect(cache.commit("board2", postGap, draft("board2"))).toBe(true);
    expect(cache.get("board2")?.dirty).toBe(false);
  });

  it("evicts missing Boards after a readable list read", () => {
    const cache = createBoardDetailCache();
    cache.save("board1", draft("board1"));
    cache.save("board2", draft("board2"));
    cache.save("board3", draft("board3"));
    const inFlightMissing = cache.beginFetch("board4");
    const inFlightKept = cache.beginFetch("board1");
    cache.evictMissing(["board1", "board3"]);
    expect(cache.get("board1")).toBeDefined();
    expect(cache.get("board2")).toBeUndefined();
    expect(cache.get("board3")).toBeDefined();
    expect(cache.invalidationVersion("board2")).toBeGreaterThan(0);
    expect(cache.isInvalidated(inFlightMissing)).toBe(true);
    expect(cache.commit("board4", inFlightMissing, draft("board4"))).toBe(false);
    expect(cache.get("board4")).toBeUndefined();
    expect(cache.isInvalidated(inFlightKept)).toBe(false);
    expect(cache.commit("board1", inFlightKept, draft("board1"))).toBe(true);
  });

  it("clears every Board and invalidates old tokens on reset", () => {
    const cache = createBoardDetailCache();
    cache.save("board1", draft("board1", { tasks: [task("t1")] }));
    const token = cache.beginFetch("board1");
    cache.reset();
    expect(cache.size()).toBe(0);
    expect(cache.get("board1")).toBeUndefined();
    expect(cache.commit("board1", token, draft("board1"))).toBe(false);
    const fresh = cache.beginFetch("board1");
    expect(fresh.epoch).not.toBe(token.epoch);
    expect(cache.commit("board1", fresh, draft("board1"))).toBe(true);
  });

  it("preserves absent threadSummaries and shallow-clones present ones", () => {
    const cache = createBoardDetailCache();
    cache.save("board1", draft("board1"));
    expect(cache.get("board1")?.threadSummaries).toBeUndefined();

    const summary = {
      thread: {
        id: "m1",
        chat: "board1",
        author: { kind: "user" as const, id: "u1" },
        preview: "Task",
        created: "2026-01-01T00:00:00Z",
        created_seq: "1",
        reply_count: 0,
        participants: [],
        last_activity: "2026-01-01T00:00:00Z",
        last_activity_seq: "1",
      },
      status: "idle" as const,
    };
    const source = { m1: summary };
    cache.save("board1", draft("board1", { threadSummaries: source }));
    const hit = cache.get("board1");
    expect(hit?.threadSummaries).toEqual({ m1: summary });
    expect(hit?.threadSummaries).not.toBe(source);
  });
});
