import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { PlanEntry, WorkPlanSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  planEntriesOf,
  type WorkProgressUpdate,
  workPlanDelta,
  workPlanSummaryFromEntries,
  workPlanUpdateSummary,
  workProgressBriefs,
  workProgressEntryVisible,
  workProgressRemainingText,
  workProgressStateOf,
  workProgressStepState,
} from "./workPlan";

beforeEach(() => {
  flush(() => setLocale("en-US"));
});

afterEach(() => {
  flush(() => setLocale("en-US"));
});

const summary = (overrides: Partial<WorkPlanSummary> = {}): WorkPlanSummary => ({
  done: 1,
  total: 4,
  doing_count: 1,
  current_title: "Write report",
  next_title: "Send report",
  updated_at: "2026-01-01T10:00:00.000Z",
  ...overrides,
});

describe("workPlanSummaryFromEntries", () => {
  it("counts done, doing, and the first pending step", () => {
    const entries: PlanEntry[] = [
      { title: "Read", state: "done" },
      { title: "Write", state: "doing" },
      { title: "Check", state: "doing" },
      { title: "Send", state: "pending" },
      { title: "Archive", state: "pending" },
    ];
    expect(workPlanSummaryFromEntries(entries, "2026-01-01T10:00:00.000Z")).toEqual({
      done: 1,
      total: 5,
      doing_count: 2,
      current_title: "Write",
      next_title: "Send",
      updated_at: "2026-01-01T10:00:00.000Z",
    });
  });

  it("omits current and next titles when no matching step exists", () => {
    expect(workPlanSummaryFromEntries([{ title: "Only", state: "done" }], "2026-01-01")).toEqual({
      done: 1,
      total: 1,
      doing_count: 0,
      updated_at: "2026-01-01",
    });
  });
});

describe("workProgressStateOf", () => {
  it("maps Task lifecycle states over chat status", () => {
    expect(workProgressStateOf({ surface: "task", taskState: "completed" })).toBe("done");
    expect(workProgressStateOf({ surface: "task", taskState: "canceled" })).toBe("cancel");
    expect(workProgressStateOf({ surface: "task", taskState: "failed" })).toBe("failed");
    expect(workProgressStateOf({ surface: "task", taskState: "blocked" })).toBe("blocked");
    expect(workProgressStateOf({ surface: "task", taskState: "paused" })).toBe("paused");
    expect(workProgressStateOf({ surface: "task", taskState: "waiting" })).toBe("waiting");
    expect(
      workProgressStateOf({ surface: "task", taskState: "in_progress", activeRun: true }),
    ).toBe("run");
    expect(workProgressStateOf({ surface: "task", taskState: "in_progress", archived: true })).toBe(
      "idle",
    );
    expect(workProgressStateOf({ surface: "task", taskState: "ready" })).toBe("idle");
  });

  it("maps chat status and waiting prerequisites", () => {
    expect(workProgressStateOf({ surface: "chat", chatStatus: "working" })).toBe("run");
    expect(workProgressStateOf({ surface: "chat", chatStatus: "waiting", waitingOn: 1 })).toBe(
      "waiting",
    );
    expect(workProgressStateOf({ surface: "chat", chatStatus: "waiting" })).toBe("paused");
    expect(workProgressStateOf({ surface: "chat", chatStatus: "failed" })).toBe("failed");
    expect(workProgressStateOf({ surface: "chat", chatStatus: "idle", waitingOn: 2 })).toBe(
      "waiting",
    );
    expect(workProgressStateOf({ surface: "chat", chatStatus: "idle", archived: true })).toBe(
      "idle",
    );
  });
});

describe("workProgressEntryVisible", () => {
  it("requires at least two steps and hides terminal or fully done surfaces", () => {
    expect(workProgressEntryVisible({ summary: summary({ total: 1 }), state: "run" })).toBe(false);
    expect(workProgressEntryVisible({ summary: summary(), state: "done" })).toBe(false);
    expect(workProgressEntryVisible({ summary: summary(), state: "cancel" })).toBe(false);
    expect(workProgressEntryVisible({ summary: summary(), state: "failed" })).toBe(true);
    expect(workProgressEntryVisible({ summary: summary(), state: "run" })).toBe(true);
    expect(workProgressEntryVisible({ summary: summary(), state: "blocked" })).toBe(true);
    expect(workProgressEntryVisible({ summary: summary(), state: "paused" })).toBe(true);
    expect(workProgressEntryVisible({ summary: summary(), state: "waiting" })).toBe(true);
    expect(
      workProgressEntryVisible({
        summary: summary({ done: 4, total: 4, doing_count: 0 }),
        state: "idle",
      }),
    ).toBe(false);
    expect(
      workProgressEntryVisible({
        summary: summary({ done: 4, total: 4, doing_count: 0 }),
        state: "waiting",
        waitingOn: 1,
      }),
    ).toBe(true);
    expect(workProgressEntryVisible({ summary: summary(), state: "idle" })).toBe(true);
  });
});

describe("workProgressStepState", () => {
  it("projects surface state onto unfinished steps", () => {
    expect(workProgressStepState({ title: "a", state: "done" }, "run")).toBe("done");
    expect(workProgressStepState({ title: "a", state: "pending" }, "run")).toBe("pending");
    expect(workProgressStepState({ title: "a", state: "doing" }, "run")).toBe("doing");
    expect(workProgressStepState({ title: "a", state: "doing" }, "paused")).toBe("paused");
    expect(workProgressStepState({ title: "a", state: "doing" }, "blocked")).toBe("blocked");
    expect(workProgressStepState({ title: "a", state: "doing" }, "failed")).toBe("failed");
    expect(workProgressStepState({ title: "a", state: "doing" }, "waiting")).toBe("waiting");
    expect(workProgressStepState({ title: "a", state: "doing" }, "cancel")).toBe("held");
    expect(workProgressStepState({ title: "a", state: "doing" }, "done")).toBe("held");
  });
});

describe("workProgressBriefs", () => {
  it("names the current step and collapses concurrent steps by locale", () => {
    const many = summary({ done: 2, total: 8, doing_count: 3, current_title: "Extract" });
    expect(
      workProgressBriefs({ summary: many, state: "run", now: Date.parse("2026-01-01T10:00:30Z") }),
    ).toMatchObject({
      long: "Working on: Extract +2",
      short: "Now: Extract +2",
      minimal: "3 in progress",
    });
    flush(() => setLocale("zh-CN"));
    expect(
      workProgressBriefs({ summary: many, state: "run", now: Date.parse("2026-01-01T10:00:30Z") }),
    ).toMatchObject({
      long: "正在做：Extract 等 3 项",
      short: "正在做：Extract 等 3 项",
      minimal: "正推进 3 项",
    });
  });

  it("describes waiting prerequisites and other states", () => {
    expect(
      workProgressBriefs({
        summary: summary(),
        state: "waiting",
        waitingOn: 1,
        waitingTitle: "PR-2",
      }).long,
    ).toBe("Waiting on 1 prerequisite · PR-2");
    expect(
      workProgressBriefs({
        summary: summary(),
        state: "waiting",
        waitingOn: 2,
        waitingTitle: "PR-2",
      }).long,
    ).toBe("Waiting on 2 prerequisites · PR-2");
    expect(workProgressBriefs({ summary: summary(), state: "waiting" }).long).toBe("Waiting");
    expect(workProgressBriefs({ summary: summary(), state: "blocked" }).long).toBe(
      "Blocked · Write report",
    );
    expect(workProgressBriefs({ summary: summary(), state: "paused" }).long).toBe(
      "Paused · Write report",
    );
    expect(workProgressBriefs({ summary: summary(), state: "failed" }).long).toBe(
      "Failed · Write report",
    );
    expect(
      workProgressBriefs({
        summary: summary({ current_title: undefined, next_title: "Send" }),
        state: "idle",
        now: Date.parse("2026-01-01T10:00:30Z"),
      }).long,
    ).toBe("Last record · just now");
    expect(workProgressBriefs({ summary: summary(), state: "done" }).long).toBe("All done");
    expect(workProgressBriefs({ summary: summary(), state: "cancel" }).long).toBe("Canceled");
    expect(workProgressBriefs({ summary: summary(), state: "pending" }).long).toBe(
      "Next: Send report",
    );
  });

  it("uses singular/plural remaining copy and last-step phrasing while running", () => {
    expect(workProgressRemainingText(summary({ done: 3, total: 4 }), "run")).toBe("Last step");
    expect(workProgressRemainingText(summary({ done: 3, total: 4 }), "paused")).toBe("1 step left");
    expect(workProgressRemainingText(summary({ done: 1, total: 4 }), "run")).toBe("3 steps left");
    expect(workProgressRemainingText(summary({ done: 4, total: 4, doing_count: 0 }), "run")).toBe(
      "All done",
    );
  });
});

describe("workPlanDelta", () => {
  const base: PlanEntry[] = [
    { title: "Read", state: "done" },
    { title: "Write", state: "doing" },
    { title: "Send", state: "pending" },
  ];

  it("reports the non-pending steps when there is no previous snapshot", () => {
    expect(workPlanDelta(null, base)).toEqual({
      changed: base.slice(0, 2),
      finishedCount: null,
      noteOnly: false,
      removedCount: 0,
    });
  });

  it("counts newly finished steps when titles stay unique and ordered", () => {
    const current: PlanEntry[] = [
      { title: "Read", state: "done" },
      { title: "Write", state: "done" },
      { title: "Send", state: "doing" },
    ];
    expect(workPlanDelta(base, current)).toEqual({
      changed: current.slice(1),
      finishedCount: 1,
      noteOnly: false,
      removedCount: 0,
    });
  });

  it("does not claim growth when a done step is reopened", () => {
    const current: PlanEntry[] = [
      { title: "Read", state: "doing" },
      { title: "Write", state: "done" },
      { title: "Send", state: "done" },
    ];
    const delta = workPlanDelta(base, current);
    expect(delta.finishedCount).toBeNull();
    expect(delta.changed.map((entry) => entry.title)).toEqual(["Read", "Write", "Send"]);
  });

  it("marks note-only changes without reporting finished steps", () => {
    const current: PlanEntry[] = [
      { title: "Read", state: "done", note: "Found the failing test" },
      { title: "Write", state: "doing" },
      { title: "Send", state: "pending" },
    ];
    expect(workPlanDelta(base, current)).toEqual({
      changed: [current[0]],
      finishedCount: 0,
      noteOnly: true,
      removedCount: 0,
    });
  });

  it("falls back to title matching when titles repeat or reorder", () => {
    const duplicatePrevious: PlanEntry[] = [
      { title: "Check", state: "done" },
      { title: "Check", state: "doing" },
    ];
    const duplicateCurrent: PlanEntry[] = [
      { title: "Check", state: "done" },
      { title: "Check", state: "done" },
    ];
    const duplicateDelta = workPlanDelta(duplicatePrevious, duplicateCurrent);
    expect(duplicateDelta.finishedCount).toBeNull();
    expect(duplicateDelta.changed).toHaveLength(2);

    const duplicatedCurrent = workPlanDelta(
      [{ title: "Check", state: "done" }],
      [
        { title: "Check", state: "done" },
        { title: "Check", state: "done" },
      ],
    );
    expect(duplicatedCurrent.changed).toHaveLength(2);

    const reordered: PlanEntry[] = [
      { title: "Send", state: "pending" },
      { title: "Read", state: "done" },
      { title: "Write", state: "doing" },
    ];
    const reorderDelta = workPlanDelta(base, reordered);
    expect(reorderDelta.finishedCount).toBeNull();
    expect(reorderDelta.changed).toEqual([]);

    const renamed: PlanEntry[] = [
      { title: "Read", state: "done" },
      { title: "Write", state: "doing" },
      { title: "Deliver", state: "pending" },
    ];
    const renameDelta = workPlanDelta(base, renamed);
    expect(renameDelta.finishedCount).toBeNull();
    expect(renameDelta.removedCount).toBe(1);
    expect(renameDelta.changed.map((entry) => entry.title)).toEqual(["Deliver"]);
  });
});

describe("workPlanUpdateSummary", () => {
  const update = (overrides: Partial<WorkProgressUpdate> = {}): WorkProgressUpdate => ({
    id: "1",
    seq: "1",
    at: "2026-01-01T10:00:00.000Z",
    chat: "h1",
    thread: null,
    run: "r1",
    authorId: "b1",
    entries: [
      { title: "Read", state: "done" },
      { title: "Write", state: "done" },
      { title: "Send", state: "pending" },
    ],
    previousEntries: [
      { title: "Read", state: "done" },
      { title: "Write", state: "doing" },
      { title: "Send", state: "pending" },
    ],
    previousDone: 1,
    previousTotal: 3,
    changed: [
      { title: "Read", state: "done" },
      { title: "Write", state: "done" },
    ],
    finishedCount: 1,
    noteOnly: false,
    removedCount: 0,
    ...overrides,
  });

  it("separates this update's finished count from the cumulative total", () => {
    expect(workPlanUpdateSummary(update())).toEqual({
      summary: "1 just finished",
      detail: "2 changes",
      beforeDone: 1,
      afterDone: 2,
      total: 3,
      allDone: false,
    });
    expect(
      workPlanUpdateSummary(
        update({ noteOnly: true, changed: [update().changed[0]!], finishedCount: 0 }),
      ),
    ).toMatchObject({
      summary: "1 step updated",
      detail: "Updated the note",
    });
    expect(
      workPlanUpdateSummary(
        update({
          entries: [
            { title: "Read", state: "done" },
            { title: "Write", state: "done" },
          ],
          previousDone: 1,
          previousTotal: 2,
          changed: [{ title: "Write", state: "done" }],
          finishedCount: 1,
        }),
      ),
    ).toMatchObject({ summary: "All done", allDone: true });
  });

  it("never claims a finished step when zero steps finished", () => {
    const allPending: PlanEntry[] = [
      { title: "Read", state: "pending" },
      { title: "Write", state: "pending" },
    ];
    const created = workPlanUpdateSummary(
      update({
        entries: allPending,
        previousEntries: null,
        previousDone: null,
        previousTotal: null,
        changed: [],
        finishedCount: null,
      }),
    );
    expect(created).toMatchObject({ summary: "Progress update", detail: "Progress update" });
    expect(created.detail).not.toContain("finished");

    const started = workPlanUpdateSummary(
      update({
        entries: [
          { title: "Read", state: "done" },
          { title: "Write", state: "doing" },
          { title: "Send", state: "pending" },
        ],
        previousEntries: [
          { title: "Read", state: "done" },
          { title: "Write", state: "pending" },
          { title: "Send", state: "pending" },
        ],
        changed: [{ title: "Write", state: "doing" }],
        finishedCount: 0,
      }),
    );
    expect(started).toMatchObject({ summary: "1 step updated", detail: "1 step updated" });

    const reopened = workPlanUpdateSummary(
      update({
        entries: [
          { title: "Read", state: "doing" },
          { title: "Write", state: "doing" },
          { title: "Send", state: "pending" },
        ],
        previousEntries: [
          { title: "Read", state: "done" },
          { title: "Write", state: "doing" },
          { title: "Send", state: "pending" },
        ],
        changed: [{ title: "Read", state: "doing" }],
        finishedCount: null,
      }),
    );
    expect(reopened).toMatchObject({ summary: "1 step updated", detail: "1 step updated" });

    const renamed = workPlanUpdateSummary(
      update({
        entries: [
          { title: "Read", state: "done" },
          { title: "Write", state: "doing" },
          { title: "Deliver", state: "pending" },
        ],
        previousEntries: [
          { title: "Read", state: "done" },
          { title: "Write", state: "doing" },
          { title: "Send", state: "pending" },
        ],
        changed: [{ title: "Deliver", state: "pending" }],
        finishedCount: null,
      }),
    );
    expect(renamed).toMatchObject({ summary: "1 step updated", detail: "1 step updated" });

    const reordered = workPlanUpdateSummary(
      update({
        entries: [
          { title: "Write", state: "doing" },
          { title: "Read", state: "done" },
          { title: "Send", state: "pending" },
        ],
        previousEntries: [
          { title: "Read", state: "done" },
          { title: "Write", state: "doing" },
          { title: "Send", state: "pending" },
        ],
        changed: [],
        finishedCount: null,
      }),
    );
    expect(reordered).toMatchObject({ summary: "Progress update", detail: "Progress update" });
  });
});

describe("planEntriesOf", () => {
  it("keeps valid entries, drops malformed rows, and rejects a missing array", () => {
    expect(planEntriesOf({ entries: "nope" })).toBeNull();
    expect(
      planEntriesOf({
        entries: [
          { title: "Read", state: "done", note: "ok" },
          { title: "Write", state: "doing", note: "  " },
          { title: "Bad", state: "blocked" },
          { state: "pending" },
          null,
          { title: "Send", state: "pending", note: "later" },
        ],
      }),
    ).toEqual([
      { title: "Read", state: "done", note: "ok" },
      { title: "Write", state: "doing" },
      { title: "Send", state: "pending", note: "later" },
    ]);
  });
});
