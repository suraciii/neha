import { describe, expect, it } from "vitest";
import type {
  Approval,
  Message,
  QuestionView,
  RunWait,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import {
  createThreadCache,
  type GroupSnapshotDraft,
  MAX_CACHED_GROUPS,
  MAX_CACHED_THREAD_MESSAGES,
  MAX_CACHED_THREADS,
  type ThreadSnapshotDraft,
} from "./threadCache";

function message(seq: number, conversation = "g1", id = `m${seq}`): Message {
  return {
    id,
    chat: conversation,
    author: { kind: "user", id: "u1" },
    acting: "u1",
    text: `text ${seq}`,
    at: "2026-01-01T00:00:00.000Z",
    seq: String(seq),
    run: null,
    file: null,
  };
}

function draft(overrides: Partial<ThreadSnapshotDraft> = {}): ThreadSnapshotDraft {
  return {
    messages: [],
    hasEarlierMessages: false,
    olderCursor: null,
    ...overrides,
  };
}

function summary(thread: string, conversation = "g1"): ThreadSummary {
  return {
    thread: {
      id: thread,
      chat: conversation,
      author: { kind: "user", id: "u1" },
      preview: thread,
      created: "2026-01-01T00:00:00.000Z",
      created_seq: thread,
      reply_count: 0,
      participants: [{ kind: "user", id: "u1" }],
      last_activity: "2026-01-01T00:00:00.000Z",
      last_activity_seq: thread,
    },
    status: "idle",
  };
}

function task(id: string, group = "g1"): TaskView {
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

describe("the thread cache", () => {
  it("keeps the most recently used Threads within the LRU bound", () => {
    const cache = createThreadCache({ maxThreads: 2 });
    cache.saveThread("g1", "t1", draft({ messages: [message(1)] }));
    cache.saveThread("g1", "t2", draft({ messages: [message(2)] }));
    expect(cache.getThread("g1", "t1")?.messages[0]?.id).toBe("m1");
    cache.saveThread("g1", "t3", draft({ messages: [message(3)] }));
    expect(cache.getThread("g1", "t2")).toBeUndefined();
    expect(cache.getThread("g1", "t1")?.messages[0]?.id).toBe("m1");
    expect(cache.getThread("g1", "t3")?.messages[0]?.id).toBe("m3");
    expect(cache.size()).toBe(2);
  });

  it("bounds the default caches at twenty-four Threads and twenty Groups", () => {
    const cache = createThreadCache();
    for (let index = 1; index <= MAX_CACHED_THREADS + 1; index += 1) {
      cache.saveThread("g1", `t${index}`, draft());
    }
    expect(cache.size()).toBe(MAX_CACHED_THREADS);
    expect(cache.getThread("g1", "t1")).toBeUndefined();
    expect(cache.getThread("g1", `t${MAX_CACHED_THREADS + 1}`)).toBeDefined();

    for (let index = 1; index <= MAX_CACHED_GROUPS + 1; index += 1) {
      cache.saveGroup(`g${index}`, { summaries: [summary("t1", `g${index}`)] });
    }
    expect(cache.groupSize()).toBe(MAX_CACHED_GROUPS);
    expect(cache.getGroup("g1")).toBeUndefined();
    expect(cache.getGroup(`g${MAX_CACHED_GROUPS + 1}`)).toBeDefined();
  });

  it("truncates a long Thread and aligns olderCursor to the kept head", () => {
    const cache = createThreadCache();
    const messages = Array.from({ length: 150 }, (_, index) => message(index + 1));
    const optimistic = { ...message(151), seq: "optimistic", id: "optimistic-1" };
    cache.saveThread("g1", "t1", draft({ messages: [...messages, optimistic] }));
    const saved = cache.getThread("g1", "t1");
    expect(saved?.messages).toHaveLength(MAX_CACHED_THREAD_MESSAGES);
    expect(saved?.messages[0]?.seq).toBe("51");
    expect(saved?.olderCursor).toBe("51");
    expect(saved?.hasEarlierMessages).toBe(true);
    expect(saved?.messages.some((entry) => entry.seq === "optimistic")).toBe(false);
  });

  it("strips optimistic and detached Messages without touching an unclipped cursor", () => {
    const cache = createThreadCache();
    const optimistic = { ...message(9), seq: "optimistic", id: "optimistic-1" };
    cache.saveThread(
      "g1",
      "t1",
      draft({
        messages: [message(1), message(2), message(3), optimistic],
        detachedMessageIds: ["m2"],
        hasEarlierMessages: true,
        olderCursor: "0",
      }),
    );
    const saved = cache.getThread("g1", "t1");
    expect(saved?.messages.map((entry) => entry.id)).toEqual(["m1", "m3"]);
    expect(saved?.hasEarlierMessages).toBe(true);
    expect(saved?.olderCursor).toBe("0");
  });

  it("keeps omitted card fields and updates cards only on existing snapshots", () => {
    const cache = createThreadCache();
    const approval = { approval: "a1", chat: "g1", run: "r1" } as unknown as Approval;
    const question = { question: "q1", chat: "g1" } as unknown as QuestionView;
    const wait = { reason: "question" } as unknown as RunWait;
    cache.saveThread(
      "g1",
      "t1",
      draft({
        messages: [message(1)],
        approvals: [approval],
        questions: [question],
        wait,
        runBot: "b1",
      }),
    );
    cache.saveThread("g1", "t1", draft({ messages: [message(1), message(2)] }));
    const kept = cache.getThread("g1", "t1");
    expect(kept?.approvals[0]?.approval).toBe("a1");
    expect(kept?.questions[0]?.question).toBe("q1");
    expect(kept?.wait?.reason).toBe("question");
    expect(kept?.runBot).toBe("b1");

    expect(
      cache.saveThreadCards("g1", "t1", {
        approvals: [],
        questions: [],
        wait: null,
        runBot: "b2",
      }),
    ).toBe(true);
    const updated = cache.getThread("g1", "t1");
    expect(updated?.approvals).toEqual([]);
    expect(updated?.wait).toBeNull();
    expect(updated?.runBot).toBe("b2");
    expect(updated?.dirty).toBe(true);

    expect(
      cache.saveThreadCards("g1", "missing", {
        approvals: [],
        questions: [],
        wait: null,
        runBot: null,
      }),
    ).toBe(false);
    expect(cache.getThread("g1", "missing")).toBeUndefined();
  });

  it("appends live Messages once, trims the head, and stops when gapped", () => {
    const cache = createThreadCache();
    const messages = Array.from({ length: MAX_CACHED_THREAD_MESSAGES }, (_, index) =>
      message(index + 1),
    );
    cache.saveThread("g1", "t1", draft({ messages }));
    expect(cache.appendLiveMessage("g1", "t1", message(101))).toBe(true);
    const appended = cache.getThread("g1", "t1");
    expect(appended?.messages).toHaveLength(MAX_CACHED_THREAD_MESSAGES);
    expect(appended?.messages[0]?.seq).toBe("2");
    expect(appended?.messages.at(-1)?.seq).toBe("101");
    expect(appended?.olderCursor).toBe("2");
    expect(appended?.hasEarlierMessages).toBe(true);
    expect(appended?.dirty).toBe(true);

    expect(cache.appendLiveMessage("g1", "t1", message(101))).toBe(false);
    expect(cache.appendLiveMessage("g1", "t1", { ...message(102), seq: "optimistic" })).toBe(false);
    expect(cache.getThread("g1", "t1")?.messages).toHaveLength(MAX_CACHED_THREAD_MESSAGES);

    cache.markAllGapped();
    expect(cache.appendLiveMessage("g1", "t1", message(102))).toBe(false);
    expect(cache.getThread("g1", "t1")?.messages.at(-1)?.seq).toBe("101");
    expect(cache.getThread("g1", "t1")?.gapped).toBe(true);
    expect(cache.getThread("g1", "t1")?.dirty).toBe(true);

    // An uncached Thread does not retain a version for every live Message.
    expect(cache.appendLiveMessage("g1", "unknown", message(1, "g1", "x1"))).toBe(false);
    expect(cache.invalidationVersion("g1", "unknown")).toBe(0);
    expect(cache.fetchSeq("g1", "unknown")).toBe(0);
  });

  it("blocks a late commit after eviction and after prefix eviction", () => {
    const cache = createThreadCache();
    const token = cache.beginThreadFetch("g1", "t1");
    expect(cache.invalidationVersion("g1", "t1")).toBe(0);
    cache.evictThread("g1", "t1");
    expect(cache.invalidationVersion("g1", "t1")).toBe(1);
    expect(cache.commitThread("g1", "t1", token, draft({ messages: [message(1)] }))).toBe(false);
    expect(cache.getThread("g1", "t1")).toBeUndefined();

    const fresh = cache.beginThreadFetch("g1", "t1");
    expect(fresh.invalidationVersion).toBe(1);
    expect(cache.commitThread("g1", "t1", fresh, draft({ messages: [message(2)] }))).toBe(true);
    expect(cache.getThread("g1", "t1")?.messages[0]?.id).toBe("m2");

    // A fetch for an uncached Thread is also blocked by a conversation prefix eviction.
    const pending = cache.beginThreadFetch("g1", "t9");
    cache.evictThreadsByConversation("g1");
    expect(cache.commitThread("g1", "t9", pending, draft({ messages: [message(3)] }))).toBe(false);
    expect(cache.getThread("g1", "t9")).toBeUndefined();
    expect(cache.getThread("g1", "t1")).toBeUndefined();
  });

  it("evicts Threads by conversation prefix without touching a longer id", () => {
    const cache = createThreadCache();
    cache.saveThread("g1", "t1", draft({ messages: [message(1)] }));
    cache.saveThread("g1", "t2", draft({ messages: [message(2)] }));
    cache.saveThread("g10", "t1", draft({ messages: [message(3, "g10")] }));
    cache.evictThreadsByConversation("g1");
    expect(cache.getThread("g1", "t1")).toBeUndefined();
    expect(cache.getThread("g1", "t2")).toBeUndefined();
    expect(cache.getThread("g10", "t1")?.messages[0]?.id).toBe("m3");
    expect(cache.invalidationVersion("g1", "t1")).toBeGreaterThan(0);
    expect(cache.invalidationVersion("g10", "t1")).toBe(0);
  });

  it("rejects a slower older fetch when a newer fetch has started", () => {
    const cache = createThreadCache();
    const older = cache.beginThreadFetch("g1", "t1");
    const newer = cache.beginThreadFetch("g1", "t1");
    expect(cache.commitThread("g1", "t1", newer, draft({ messages: [message(2)] }))).toBe(true);
    expect(cache.commitThread("g1", "t1", older, draft({ messages: [message(1)] }))).toBe(false);
    expect(cache.getThread("g1", "t1")?.messages[0]?.id).toBe("m2");
    expect(cache.getThread("g1", "t1")?.fetchSeq).toBe(newer.fetchSeq);
    expect(cache.fetchSeq("g1", "t1")).toBe(newer.fetchSeq);
    expect(cache.isThreadSuperseded(older)).toBe(true);
    expect(cache.isThreadCurrent(older)).toBe(false);
    expect(cache.isThreadInvalidated(older)).toBe(false);
  });

  it("preserves dirty and gapped on a commit that raced a live mutation or gap", () => {
    const cache = createThreadCache();
    cache.saveThread("g1", "t1", draft({ messages: [message(1)] }));
    const live = cache.beginThreadFetch("g1", "t1");
    cache.appendLiveMessage("g1", "t1", message(2));
    expect(cache.hasNewerThreadMutations(live)).toBe(true);
    expect(cache.isThreadCurrent(live)).toBe(true);
    expect(cache.commitThread("g1", "t1", live, draft({ messages: [message(1)] }))).toBe(true);
    expect(cache.getThread("g1", "t1")?.dirty).toBe(true);

    const gapped = cache.beginThreadFetch("g1", "t1");
    cache.markAllGapped();
    expect(cache.hasNewerThreadMutations(gapped)).toBe(true);
    expect(
      cache.commitThread("g1", "t1", gapped, draft({ messages: [message(1), message(2)] })),
    ).toBe(true);
    const afterGap = cache.getThread("g1", "t1");
    expect(afterGap?.messages.map((entry) => entry.id)).toEqual(["m1", "m2"]);
    expect(afterGap?.gapped).toBe(true);
    expect(afterGap?.dirty).toBe(true);
  });

  it("merges Group summaries and Tasks independently and blocks late commits", () => {
    const cache = createThreadCache();
    const summaries = [summary("t1")];
    const tasks = [task("k1")];
    const summariesToken = cache.beginGroupFetch("g1", "summaries");
    const tasksToken = cache.beginGroupFetch("g1", "tasks");
    expect(cache.commitGroup("g1", summariesToken, { summaries })).toBe(true);
    expect(cache.commitGroup("g1", tasksToken, { tasks })).toBe(true);
    const group = cache.getGroup("g1");
    expect(group?.summaries).toEqual(summaries);
    expect(group?.tasks).toEqual(tasks);
    expect(group?.summariesLoaded).toBe(true);
    expect(group?.tasksLoaded).toBe(true);

    // Refreshing one part keeps the other part.
    const refresh = cache.beginGroupFetch("g1", "summaries");
    cache.saveGroup("g1", { tasks: [task("k2")] });
    expect(cache.commitGroup("g1", refresh, { summaries: [] })).toBe(true);
    const merged = cache.getGroup("g1");
    expect(merged?.summaries).toEqual([]);
    expect(merged?.tasks.map((entry) => entry.task)).toEqual(["k2"]);
    expect(merged?.dirty).toBe(true);

    // Superseded and evicted Group fetches are rejected.
    const older = cache.beginGroupFetch("g1", "tasks");
    const newer = cache.beginGroupFetch("g1", "tasks");
    expect(cache.isGroupSuperseded(older)).toBe(true);
    expect(cache.commitGroup("g1", newer, { tasks: [task("k3")] })).toBe(true);
    expect(cache.commitGroup("g1", older, { tasks: [task("k4")] })).toBe(false);
    expect(cache.getGroup("g1")?.tasks.map((entry) => entry.task)).toEqual(["k3"]);

    const pending = cache.beginGroupFetch("g2", "summaries");
    cache.evictGroup("g2");
    expect(cache.commitGroup("g2", pending, { summaries: [summary("t1", "g2")] })).toBe(false);
    expect(cache.getGroup("g2")).toBeUndefined();
    expect(cache.groupInvalidationVersion("g2")).toBeGreaterThan(0);

    cache.markGroupDirty("g1");
    expect(cache.getGroup("g1")?.dirty).toBe(true);
  });

  it("clears every Thread and Group and invalidates old tokens on reset", () => {
    const cache = createThreadCache();
    cache.saveThread("g1", "t1", draft({ messages: [message(1)] }));
    cache.saveGroup("g1", { summaries: [summary("t1")], tasks: [task("k1")] });
    const threadToken = cache.beginThreadFetch("g1", "t1");
    const groupToken = cache.beginGroupFetch("g1", "summaries");
    cache.reset();
    expect(cache.size()).toBe(0);
    expect(cache.groupSize()).toBe(0);
    expect(cache.getThread("g1", "t1")).toBeUndefined();
    expect(cache.getGroup("g1")).toBeUndefined();
    expect(cache.commitThread("g1", "t1", threadToken, draft())).toBe(false);
    expect(cache.commitGroup("g1", groupToken, { summaries: [] })).toBe(false);
    const freshThread = cache.beginThreadFetch("g1", "t1");
    const freshGroup = cache.beginGroupFetch("g1", "summaries");
    expect(freshThread.epoch).not.toBe(threadToken.epoch);
    expect(freshGroup.epoch).not.toBe(groupToken.epoch);
    expect(cache.commitThread("g1", "t1", freshThread, draft())).toBe(true);
    expect(cache.commitGroup("g1", freshGroup, { summaries: [] })).toBe(true);
  });

  it("marks cached Groups dirty on a record gap and keeps them readable", () => {
    const cache = createThreadCache();
    const groupDraft: GroupSnapshotDraft = { summaries: [summary("t1")] };
    cache.saveGroup("g1", groupDraft);
    cache.markAllGapped();
    expect(cache.getGroup("g1")?.dirty).toBe(true);
    expect(cache.getGroup("g1")?.summaries).toHaveLength(1);
  });

  it("evicts missing Threads strictly by container kind and invalidates in-flight fetches", () => {
    const cache = createThreadCache();
    cache.saveThread("g1", "t1", draft({ kind: "group", messages: [message(1, "g1")] }));
    cache.saveThread("g2", "t1", draft({ kind: "group", messages: [message(2, "g2")] }));
    cache.saveThread("b1", "t1", draft({ kind: "board", messages: [message(3, "b1")] }));
    cache.saveThread("h1", "t1", draft({ kind: "chat", messages: [message(4, "h1")] }));
    const inFlightGroup = cache.beginThreadFetch("g3", "t1", "group");
    const inFlightBoard = cache.beginThreadFetch("b2", "t1", "board");
    const inFlightGroupWorkspace = cache.beginGroupFetch("g3", "summaries");
    cache.saveGroup("g1", { summaries: [summary("t1", "g1")] });
    cache.saveGroup("g2", { summaries: [summary("t1", "g2")] });

    cache.evictMissingThreads("group", ["g1"]);
    cache.evictMissingGroups(["g1"]);
    expect(cache.getThread("g1", "t1")).toBeDefined();
    expect(cache.getThread("g2", "t1")).toBeUndefined();
    expect(cache.isThreadInvalidated(inFlightGroup)).toBe(true);
    expect(cache.commitThread("g3", "t1", inFlightGroup, draft({ kind: "group" }))).toBe(false);
    expect(cache.getGroup("g1")).toBeDefined();
    expect(cache.getGroup("g2")).toBeUndefined();
    expect(cache.isGroupInvalidated(inFlightGroupWorkspace)).toBe(true);
    expect(cache.commitGroup("g3", inFlightGroupWorkspace, { summaries: [] })).toBe(false);
    // Board and Chat threads remain untouched by Group eviction.
    expect(cache.getThread("b1", "t1")).toBeDefined();
    expect(cache.isThreadInvalidated(inFlightBoard)).toBe(false);
    expect(cache.getThread("h1", "t1")).toBeDefined();

    cache.evictMissingThreads("board", []);
    expect(cache.getThread("b1", "t1")).toBeUndefined();
    expect(cache.isThreadInvalidated(inFlightBoard)).toBe(true);
    expect(cache.commitThread("b2", "t1", inFlightBoard, draft({ kind: "board" }))).toBe(false);
    expect(cache.getThread("g1", "t1")).toBeDefined();
    expect(cache.getThread("h1", "t1")).toBeDefined();
  });
});
