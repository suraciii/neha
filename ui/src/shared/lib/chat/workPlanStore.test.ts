import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type {
  Chat,
  Group,
  PlanEntry,
  RecordEvent,
  TaskView,
  ThreadSummary,
  WorkPlan,
  WorkPlanSummary,
} from "@/shared/api";
import { createWorkPlanStore } from "./workPlanStore";

const at = (minute: number) =>
  new Date(Date.UTC(2026, 0, 1, 10, 0, 0, 0) + minute * 60_000).toISOString();

const summary = (overrides: Partial<WorkPlanSummary> = {}): WorkPlanSummary => ({
  done: 1,
  total: 3,
  doing_count: 1,
  current_title: "Write",
  next_title: "Send",
  updated_at: at(0),
  ...overrides,
});

const plan = (entries: PlanEntry[], updatedAt = at(0)): WorkPlan => ({
  entries,
  updated_at: updatedAt,
});

const event = (input: {
  seq: string;
  chat?: string;
  thread?: string | null;
  entries: PlanEntry[];
  at?: string;
  run?: string | null;
  author?: string | null;
}): RecordEvent =>
  ({
    seq: input.seq,
    kind: "neha.work_plan.updated",
    at: input.at ?? at(0),
    author: input.author === null ? undefined : { kind: "bot", id: input.author ?? "b1" },
    data: {
      chat: input.chat ?? "h1",
      ...(input.thread !== undefined ? { thread: input.thread } : {}),
      ...(input.run !== undefined ? { run: input.run } : {}),
      entries: input.entries,
    },
  }) as unknown as RecordEvent;

const entries: PlanEntry[] = [
  { title: "Read", state: "done" },
  { title: "Write", state: "doing" },
  { title: "Send", state: "pending" },
];

describe("createWorkPlanStore seeding", () => {
  it("keeps the newest seed and lets a newer summary replace a full plan", () => {
    const store = createWorkPlanStore();
    store.seedPlan("h1", null, plan(entries, at(2)));
    flush();
    expect(store.hasSurface("h1", null)).toBe(true);
    expect(store.summaryOf("h1", null)).toMatchObject({ done: 1, total: 3, updated_at: at(2) });
    expect(store.planOf("h1", null)?.entries).toEqual(entries);

    // An older summary does not roll the plan back.
    store.seedSummary("h1", null, summary({ updated_at: at(1), done: 0 }));
    flush();
    expect(store.planOf("h1", null)?.entries).toEqual(entries);
    expect(store.summaryOf("h1", null)?.updated_at).toBe(at(2));

    // A summary at the same timestamp keeps the complete entries.
    store.seedSummary("h1", null, summary({ updated_at: at(2), done: 1 }));
    flush();
    expect(store.planOf("h1", null)?.entries).toEqual(entries);

    // A newer summary without entries replaces the full plan with counts.
    store.seedSummary("h1", null, summary({ updated_at: at(3), done: 2 }));
    flush();
    expect(store.planOf("h1", null)).toBeNull();
    expect(store.summaryOf("h1", null)).toMatchObject({ done: 2, updated_at: at(3) });
  });

  it("seeds chats, groups, threads, and tasks without clearing live progress", () => {
    const store = createWorkPlanStore();
    const chat = {
      id: "h1",
      work_plan_summary: summary(),
    } as unknown as Chat;
    store.seedChat(chat);
    flush();
    expect(store.summaryOf("h1", null)).toEqual(summary());
    store.seedChat({ id: "h1" } as unknown as Chat);
    flush();
    expect(store.hasSurface("h1", null)).toBe(true);
    expect(store.summaryOf("h1", null)).toEqual(summary());

    const group = {
      id: "g1",
      active_runs: [
        { thread_id: "t1", work_plan_summary: summary({ updated_at: at(1) }) },
        { thread_id: null, work_plan_summary: summary({ updated_at: at(2) }) },
      ],
    } as unknown as Group;
    store.seedGroup(group);
    flush();
    expect(store.summaryOf("g1", "t1")?.updated_at).toBe(at(1));
    expect(store.hasSurface("g1", null)).toBe(false);
    store.seedGroup({
      id: "g1",
      active_runs: [{ thread_id: "t1" }, { thread_id: null }],
    } as unknown as Group);
    flush();
    expect(store.summaryOf("g1", "t1")?.updated_at).toBe(at(1));

    const thread = {
      thread: {
        id: "t2",
        chat: "g1",
        work_plan_summary: summary({ updated_at: at(4), done: 0 }),
      },
      status: "idle",
    } as unknown as ThreadSummary;
    store.seedThread(thread);
    flush();
    expect(store.summaryOf("g1", "t2")?.updated_at).toBe(at(4));

    const threadWithPlan = {
      thread: { id: "t2", chat: "g1" },
      work_plan: plan(entries, at(5)),
      status: "working",
    } as unknown as ThreadSummary;
    store.seedThread(threadWithPlan);
    flush();
    expect(store.planOf("g1", "t2")?.entries).toEqual(entries);

    const task = {
      task: "k1",
      group: "g1",
      thread: "t3",
      root_message: "t3",
      work_plan_summary: summary({ updated_at: at(6) }),
    } as unknown as TaskView;
    store.seedTask(task);
    flush();
    expect(store.summaryOf("g1", "t3")?.updated_at).toBe(at(6));
  });
});

describe("createWorkPlanStore events and reads", () => {
  it("dedupes by seq, records deltas, and preserves update history after clear", () => {
    const store = createWorkPlanStore();
    store.applyEvent(event({ seq: "s1", entries, at: at(0) }));
    flush();
    expect(store.planOf("h1", null)?.entries).toEqual(entries);
    expect(store.updatesOf("h1", null)).toHaveLength(1);
    expect(store.updatesOf("h1", null)[0]).toMatchObject({
      id: "s1",
      seq: "s1",
      chat: "h1",
      thread: null,
      run: null,
      previousEntries: null,
      previousDone: null,
      changed: entries.slice(0, 2),
      finishedCount: null,
    });

    // The same event seq is ignored.
    store.applyEvent(event({ seq: "s1", entries, at: at(0) }));
    flush();
    expect(store.updatesOf("h1", null)).toHaveLength(1);

    const nextEntries: PlanEntry[] = [
      { title: "Read", state: "done" },
      { title: "Write", state: "done" },
      { title: "Send", state: "pending" },
    ];
    store.applyEvent(event({ seq: "s2", entries: nextEntries, at: at(1), run: "r1" }));
    flush();
    expect(store.updatesOf("h1", null)).toHaveLength(2);
    expect(store.updatesOf("h1", null)[1]).toMatchObject({
      run: "r1",
      previousDone: 1,
      previousTotal: 3,
      finishedCount: 1,
      changed: [nextEntries[1]],
    });

    // An empty list clears the live surface without adding an update row.
    store.applyEvent(event({ seq: "s3", entries: [], at: at(2) }));
    flush();
    expect(store.hasSurface("h1", null)).toBe(true);
    expect(store.planOf("h1", null)).toBeNull();
    expect(store.summaryOf("h1", null)).toBeNull();
    expect(store.updatesOf("h1", null)).toHaveLength(2);

    // A later update starts from no previous snapshot and keeps older history.
    store.applyEvent(event({ seq: "s4", entries, at: at(3) }));
    flush();
    expect(store.updatesOf("h1", null)).toHaveLength(3);
    expect(store.updatesOf("h1", null)[2]).toMatchObject({
      previousEntries: null,
      previousDone: null,
      finishedCount: null,
    });
  });

  it("caps update history at 50 and seen seqs at 256 per surface", () => {
    const store = createWorkPlanStore();
    for (let index = 0; index < 55; index += 1) {
      store.applyEvent(event({ seq: `s${index}`, entries, at: at(index) }));
      flush();
    }
    const updates = store.updatesOf("h1", null);
    expect(updates).toHaveLength(50);
    expect(updates[0]?.seq).toBe("s5");
    expect(updates.at(-1)?.seq).toBe("s54");

    for (let index = 0; index < 260; index += 1) {
      store.applyEvent(event({ seq: `t${index}`, entries, at: at(index) }));
      flush();
    }
    // An evicted seq is no longer deduped; the newest seq still is.
    const before = store.updatesOf("h1", null).length;
    store.applyEvent(event({ seq: "t259", entries, at: at(259) }));
    flush();
    expect(store.updatesOf("h1", null).length).toBe(before);
    expect(store.updatesOf("h1", null).at(-1)?.seq).toBe("t259");
    store.applyEvent(event({ seq: "t0", entries, at: at(300) }));
    flush();
    expect(store.updatesOf("h1", null).length).toBe(before);
    expect(store.updatesOf("h1", null).at(-1)?.seq).toBe("t0");
  });

  it("keeps surfaces isolated and clears only the named one", () => {
    const store = createWorkPlanStore();
    store.applyEvent(event({ seq: "s1", chat: "h1", entries, at: at(0) }));
    flush();
    store.applyEvent(
      event({ seq: "s2", chat: "g1", thread: "t1", entries: entries.slice(0, 2), at: at(0) }),
    );
    flush();
    expect(store.summaryOf("h1", null)?.total).toBe(3);
    expect(store.summaryOf("g1", "t1")?.total).toBe(2);
    expect(store.summaryOf("g1", null)).toBeNull();
    store.clear("h1", null);
    flush();
    expect(store.summaryOf("h1", null)).toBeNull();
    expect(store.summaryOf("g1", "t1")?.total).toBe(2);
    expect(store.updatesOf("g1", "t1")).toHaveLength(1);

    store.reset();
    flush();
    expect(store.hasSurface("g1", "t1")).toBe(false);
    expect(store.updatesOf("g1", "t1")).toEqual([]);
  });

  it("applies a read only while its token still matches", () => {
    const store = createWorkPlanStore();
    store.seedSummary("h1", null, summary({ updated_at: at(1), done: 0 }));
    flush();

    const first = store.beginRead("h1", null);
    flush();
    const second = store.beginRead("h1", null);
    flush();
    // The first read is superseded by the second beginRead.
    store.applyRead(first, { plan: plan(entries, at(2)) });
    flush();
    expect(store.planOf("h1", null)).toBeNull();
    expect(store.summaryOf("h1", null)?.done).toBe(0);

    // An event between beginRead and applyRead invalidates the read.
    const third = store.beginRead("h1", null);
    flush();
    store.applyEvent(event({ seq: "s1", entries, at: at(3) }));
    flush();
    store.applyRead(third, { plan: plan(entries, at(2)) });
    flush();
    expect(store.summaryOf("h1", null)?.updated_at).toBe(at(3));

    // A matching read applies its plan or clears with a null plan.
    const fresh = store.beginRead("h1", null);
    flush();
    store.applyRead(fresh, { plan: plan(entries, at(4)) });
    flush();
    expect(store.planOf("h1", null)?.updated_at).toBe(at(4));
    const cleared = store.beginRead("h1", null);
    flush();
    store.applyRead(cleared, { plan: null, summary: null });
    flush();
    expect(store.summaryOf("h1", null)).toBeNull();
    expect(store.planOf("h1", null)).toBeNull();

    // A matching read with a summary-only snapshot updates counts.
    const summaryRead = store.beginRead("h1", null);
    flush();
    store.applyRead(summaryRead, { summary: summary({ updated_at: at(5), done: 3 }) });
    flush();
    expect(store.summaryOf("h1", null)).toMatchObject({ done: 3, updated_at: at(5) });
    expect(second.read).toBe(2);
  });

  it("never revives a cleared surface from an older seed or event", () => {
    const store = createWorkPlanStore();
    store.applyEvent(event({ seq: "s1", chat: "h1", entries, at: at(2) }));
    store.applyEvent(event({ seq: "s2", chat: "h1", entries: [], at: at(3) }));
    flush();
    expect(store.hasSurface("h1", null)).toBe(true);
    expect(store.planOf("h1", null)).toBeNull();

    store.seedSummary("h1", null, summary({ updated_at: at(2) }));
    store.seedPlan("h1", null, plan(entries, at(2)));
    store.seedChat({
      id: "h1",
      work_plan_summary: summary({ updated_at: at(2) }),
    } as unknown as Chat);
    store.applyEvent(event({ seq: "old", chat: "h1", entries, at: at(1) }));
    flush();
    expect(store.planOf("h1", null)).toBeNull();
    expect(store.summaryOf("h1", null)).toBeNull();
    expect(store.updatesOf("h1", null)).toHaveLength(1);

    store.seedSummary("h1", null, summary({ updated_at: at(4), done: 2 }));
    flush();
    expect(store.summaryOf("h1", null)).toMatchObject({ done: 2, updated_at: at(4) });

    store.applyEvent(event({ seq: "s3", chat: "g1", thread: "t1", entries, at: at(2) }));
    store.applyEvent(event({ seq: "s4", chat: "g1", thread: "t1", entries: [], at: at(3) }));
    flush();
    store.seedThread({
      thread: { id: "t1", chat: "g1", work_plan_summary: summary({ updated_at: at(2) }) },
      work_plan: plan(entries, at(2)),
      status: "idle",
    } as unknown as ThreadSummary);
    store.seedTask({
      task: "k1",
      group: "g1",
      thread: "t1",
      root_message: "t1",
      work_plan_summary: summary({ updated_at: at(2) }),
    } as unknown as TaskView);
    flush();
    expect(store.planOf("g1", "t1")).toBeNull();
    expect(store.summaryOf("g1", "t1")).toBeNull();

    store.clear("h1", null, at(5));
    flush();
    store.seedPlan("h1", null, plan(entries, at(4)));
    store.seedSummary("h1", null, summary({ updated_at: at(5) }));
    flush();
    expect(store.summaryOf("h1", null)).toBeNull();
    store.seedSummary("h1", null, summary({ updated_at: at(6), done: 3 }));
    flush();
    expect(store.summaryOf("h1", null)).toMatchObject({ done: 3, updated_at: at(6) });
  });

  it("keeps live progress when a late list snapshot arrives", () => {
    const store = createWorkPlanStore();
    store.applyEvent(event({ seq: "s1", chat: "h1", entries, at: at(3) }));
    store.seedChats([
      { id: "h1" } as unknown as Chat,
      { id: "h1", work_plan_summary: summary({ updated_at: at(2) }) } as unknown as Chat,
    ]);
    flush();
    expect(store.planOf("h1", null)?.entries).toEqual(entries);

    store.applyEvent(event({ seq: "s2", chat: "g1", thread: "t1", entries, at: at(3) }));
    store.seedGroups([
      {
        id: "g1",
        active_runs: [
          { thread_id: "t1", work_plan_summary: summary({ updated_at: at(2) }) },
          { thread_id: "t2" },
        ],
      },
    ] as unknown as Group[]);
    flush();
    expect(store.planOf("g1", "t1")?.entries).toEqual(entries);
    expect(store.hasSurface("g1", "t2")).toBe(false);
  });

  it("keeps read tokens unset until a read settles and ignores stale reads", () => {
    const store = createWorkPlanStore();
    const token = store.beginRead("h1", null);
    flush();
    expect(store.hasSurface("h1", null)).toBe(false);

    store.applyRead(token, { plan: plan(entries, at(1)) });
    flush();
    expect(store.hasSurface("h1", null)).toBe(true);
    expect(store.planOf("h1", null)?.entries).toEqual(entries);

    const stale = store.beginRead("h1", null);
    const newer: PlanEntry[] = [
      { title: "Read", state: "done" },
      { title: "Write", state: "done" },
      { title: "Send", state: "doing" },
    ];
    store.applyEvent(event({ seq: "s1", entries: newer, at: at(2) }));
    store.applyRead(stale, { plan: plan(entries, at(1)) });
    flush();
    expect(store.planOf("h1", null)?.entries).toEqual(newer);
  });

  it("ignores a catch-up event older than the live snapshot", () => {
    const store = createWorkPlanStore();
    store.seedPlan("h1", null, plan(entries, at(5)));
    store.applyEvent(event({ seq: "s1", entries: entries.slice(0, 2), at: at(2) }));
    flush();
    expect(store.planOf("h1", null)?.updated_at).toBe(at(5));
    expect(store.planOf("h1", null)?.entries).toEqual(entries);
    expect(store.updatesOf("h1", null)).toEqual([]);
  });

  it("normalizes an empty thread string to the chat surface", () => {
    const store = createWorkPlanStore();
    store.applyEvent(event({ seq: "s1", chat: "h1", thread: "", entries, at: at(1) }));
    flush();
    expect(store.summaryOf("h1", null)?.total).toBe(3);
    expect(store.updatesOf("h1", null)[0]?.thread).toBeNull();
    const token = store.beginRead("h1", "");
    expect(token.thread).toBeNull();
  });
});
