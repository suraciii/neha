import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { Card, TaskState, TaskStatusEntryHydration } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import {
  activeWaitPointer,
  deriveTaskStatusPresentation,
  detailCompletedVisibleCount,
  fallbackListItemEntry,
  fallbackTaskRefEntry,
  isTaskSummaryDraft,
  listVisibleCount,
  parseTaskDetailCardInput,
  parseTaskListCardInput,
  projectTaskSummary,
  resolveTaskStatusRowReason,
  sanitizeTaskStatusText,
  shouldShowArchivedTag,
  shouldShowAssignee,
  shouldShowListFooter,
  sortTaskStatusListItems,
  sortTaskSummaryItems,
  TASK_DETAIL_CARD_KIND,
  TASK_LIST_CARD_KIND,
  TASK_SUMMARY_BUCKET_ORDER,
  taskCompletedTimeLabel,
  taskListCardHasEmptyItems,
  taskStatusWord,
  taskSummaryBucket,
  taskSummaryCounts,
  taskSummarySortRank,
} from "./taskStatusCard";

const TASK = "0190a5b0-0000-7000-8000-000000000001";
const TASK2 = "0190a5b0-0000-7000-8000-000000000002";
const GROUP = "0190a5b0-0000-7000-8000-000000000003";
const GROUP2 = "0190a5b0-0000-7000-8000-000000000004";
const THREAD = "0190a5b0-0000-7000-8000-000000000005";
const THREAD2 = "0190a5b0-0000-7000-8000-000000000006";
const BOT = "0190a5b0-0000-7000-8000-000000000007";
const BOT2 = "0190a5b0-0000-7000-8000-000000000008";
const PAGE = "0190a5b0-0000-7000-8000-000000000009";

function card(kind: string, input: unknown): Card {
  return { kind, input } as unknown as Card;
}

function entry(overrides: Partial<TaskStatusEntryHydration> = {}): TaskStatusEntryHydration {
  return {
    kind: "task",
    task: TASK,
    group: GROUP,
    thread: THREAD,
    title: "Ship login",
    group_name: "Launch",
    group_bot_count: 2,
    state: "in_progress",
    activity: "idle",
    ...overrides,
  };
}

function listInput(overrides: Record<string, unknown> = {}) {
  return {
    title: "Release train",
    items: [
      {
        kind: "task",
        task: TASK,
        group: GROUP,
        thread: THREAD,
        title: "Ship login",
        state: "in_progress",
        note: "Waiting on review",
        note_state: "in_progress",
      },
      {
        kind: "thread",
        group: GROUP2,
        thread: THREAD2,
        title: "@dev please check",
      },
    ],
    preserve_order: false,
    ...overrides,
  };
}

function detailInput(overrides: Record<string, unknown> = {}) {
  return {
    task: TASK,
    group: GROUP,
    thread: THREAD,
    state: "in_progress",
    completed: [{ text: "Wrote the migration" }],
    next_steps: [{ owner: "bot", text: "Run the test suite" }],
    ...overrides,
  };
}

afterEach(() => {
  setLocale("en-US");
});

describe("parseTaskListCardInput", () => {
  it("accepts valid task and thread rows with notes and truncation metadata", () => {
    const parsed = parseTaskListCardInput(card(TASK_LIST_CARD_KIND, listInput({ total_count: 9 })));
    expect(parsed).not.toBeNull();
    expect(parsed?.items).toHaveLength(2);
    expect(parsed?.items[0]).toMatchObject({
      kind: "task",
      task: TASK,
      note: "Waiting on review",
      note_state: "in_progress",
    });
    expect(parsed?.items[1]).toMatchObject({ kind: "thread", thread: THREAD2 });
    expect(parsed?.total_count).toBe(9);
    // One surviving item is valid after read-time permission pruning.
    expect(
      parseTaskListCardInput(
        card(TASK_LIST_CARD_KIND, {
          title: "One left",
          items: [listInput().items[0]],
          preserve_order: true,
        }),
      )?.items,
    ).toHaveLength(1);
  });

  it("rejects unknown keys, nulls, malformed rows, and invalid bounds", () => {
    const base = listInput();
    expect(
      parseTaskListCardInput(card(TASK_LIST_CARD_KIND, { ...base, subtitle: "x" })),
    ).toBeNull();
    expect(parseTaskListCardInput(card(TASK_LIST_CARD_KIND, { ...base, title: null }))).toBeNull();
    expect(
      parseTaskListCardInput(card(TASK_LIST_CARD_KIND, { ...base, title: "x".repeat(61) })),
    ).toBeNull();
    expect(parseTaskListCardInput(card(TASK_LIST_CARD_KIND, { ...base, items: [] }))).toBeNull();
    expect(
      parseTaskListCardInput(
        card(TASK_LIST_CARD_KIND, {
          ...base,
          items: Array.from({ length: 21 }, (_, index) => ({
            kind: "thread",
            group: GROUP,
            thread: `${THREAD.slice(0, -2)}${String(index + 10)}`,
            title: `Topic ${index}`,
          })),
        }),
      ),
    ).toBeNull();
    expect(
      parseTaskListCardInput(
        card(TASK_LIST_CARD_KIND, {
          ...base,
          items: [base.items[0], base.items[0]],
        }),
      ),
    ).toBeNull();
    expect(
      parseTaskListCardInput(
        card(TASK_LIST_CARD_KIND, {
          ...base,
          items: [{ ...base.items[0], note_state: undefined }],
        }),
      ),
    ).toBeNull();
    expect(
      parseTaskListCardInput(
        card(TASK_LIST_CARD_KIND, {
          ...base,
          items: [{ ...base.items[1], task: TASK }],
        }),
      ),
    ).toBeNull();
    expect(
      parseTaskListCardInput(
        card(TASK_LIST_CARD_KIND, {
          ...base,
          items: [{ ...base.items[0], title: "@bot" }],
        }),
      ),
    ).toBeNull();
    expect(
      parseTaskListCardInput(card(TASK_LIST_CARD_KIND, { ...base, total_count: 2 })),
    ).toBeNull();
    expect(
      parseTaskListCardInput(card(TASK_LIST_CARD_KIND, { ...base, total_count: 10001 })),
    ).toBeNull();
    expect(
      parseTaskListCardInput({ kind: TASK_LIST_CARD_KIND, input: base, result: {} } as Card),
    ).toBeNull();
    expect(
      parseTaskListCardInput(card(TASK_LIST_CARD_KIND, { ...base, title: "Bad\u202eTitle" })),
    ).toBeNull();
    expect(
      parseTaskListCardInput(card(TASK_LIST_CARD_KIND, { ...base, title: "Bad\nTitle" })),
    ).toBeNull();
  });
});

describe("parseTaskDetailCardInput", () => {
  it("accepts each detail state and optional evidence links", () => {
    expect(parseTaskDetailCardInput(card(TASK_DETAIL_CARD_KIND, detailInput()))).not.toBeNull();
    expect(
      parseTaskDetailCardInput(
        card(
          TASK_DETAIL_CARD_KIND,
          detailInput({
            completed: [
              {
                text: "Updated the settings page",
                link: { label: "验收页", url: "https://example.com/acceptance" },
              },
            ],
            next_steps: [
              {
                owner: "user",
                text: "Approve the release",
                link: { label: "Decision", url: "neha:page/0190a5b0-0000-7000-8000-000000000009" },
              },
            ],
          }),
        ),
      ),
    ).not.toBeNull();
    expect(
      parseTaskDetailCardInput(
        card(
          TASK_DETAIL_CARD_KIND,
          detailInput({
            state: "completed",
            completed: [{ text: "Done" }, { text: "Verified" }],
            next_steps: [],
          }),
        ),
      ),
    ).not.toBeNull();
    expect(
      parseTaskDetailCardInput(
        card(
          TASK_DETAIL_CARD_KIND,
          detailInput({
            state: "failed",
            failure: {
              reason: "Tests failed",
              link: { label: "Log", url: "http://127.0.0.1:8080/log" },
            },
          }),
        ),
      ),
    ).not.toBeNull();
  });

  it("enforces anti-single, terminal shrinkage, blocked owner, and safe link rules", () => {
    expect(
      parseTaskDetailCardInput(
        card(
          TASK_DETAIL_CARD_KIND,
          detailInput({ completed: [{ text: "Only one" }], next_steps: [] }),
        ),
      ),
    ).toBeNull();
    expect(
      parseTaskDetailCardInput(
        card(
          TASK_DETAIL_CARD_KIND,
          detailInput({
            completed: [{ text: "One" }],
            next_steps: [],
            failure: { reason: "Boom" },
          }),
        ),
      ),
    ).not.toBeNull();
    expect(
      parseTaskDetailCardInput(
        card(
          TASK_DETAIL_CARD_KIND,
          detailInput({ state: "completed", next_steps: [{ owner: "bot", text: "More" }] }),
        ),
      ),
    ).toBeNull();
    expect(
      parseTaskDetailCardInput(
        card(
          TASK_DETAIL_CARD_KIND,
          detailInput({ state: "completed", failure: { reason: "Late" } }),
        ),
      ),
    ).toBeNull();
    expect(
      parseTaskDetailCardInput(card(TASK_DETAIL_CARD_KIND, detailInput({ state: "failed" }))),
    ).toBeNull();
    expect(
      parseTaskDetailCardInput(
        card(
          TASK_DETAIL_CARD_KIND,
          detailInput({ state: "blocked", next_steps: [{ owner: "bot", text: "Bot step" }] }),
        ),
      ),
    ).toBeNull();
    expect(
      parseTaskDetailCardInput(
        card(
          TASK_DETAIL_CARD_KIND,
          detailInput({
            next_steps: [
              {
                owner: "bot",
                text: "Run tests",
                link: { label: "Log", url: "https://example.com" },
              },
            ],
          }),
        ),
      ),
    ).toBeNull();
    for (const link of [
      { label: "Insecure", url: "http://example.com/log" },
      { label: "Creds", url: "https://user:pass@example.com/log" },
      { label: "x".repeat(25), url: "https://example.com/log" },
      { label: "0190a5b0-0000-7000-8000-000000000001", url: "https://example.com" },
      { label: "Bad", url: "neha:page/not-a-uuid" },
      { label: "Bad", url: "https://example.com/a b" },
    ]) {
      expect(
        parseTaskDetailCardInput(
          card(TASK_DETAIL_CARD_KIND, detailInput({ completed: [{ text: "Fact", link }] })),
        ),
      ).toBeNull();
    }
    expect(
      parseTaskDetailCardInput(card(TASK_DETAIL_CARD_KIND, { ...detailInput(), extra: true })),
    ).toBeNull();
    expect(
      parseTaskDetailCardInput(card(TASK_DETAIL_CARD_KIND, detailInput({ state: "draft" }))),
    ).toBeNull();
    expect(
      parseTaskDetailCardInput(card(TASK_DETAIL_CARD_KIND, { ...detailInput(), completed: null })),
    ).toBeNull();

    for (const url of [
      "https://example.com",
      "https://GitHub.com/org/repo",
      "https://example.com/文档",
      "http://localhost:3000",
      "http://localhost?x=1",
    ]) {
      expect(
        parseTaskDetailCardInput(
          card(
            TASK_DETAIL_CARD_KIND,
            detailInput({
              completed: [{ text: "One" }, { text: "Fact", link: { label: "Link", url } }],
            }),
          ),
        ),
        url,
      ).not.toBeNull();
    }
    for (const link of [
      { label: "Link", url: "https:example.com" },
      { label: "Link", url: "https://@example.com/a" },
      { label: "Link", url: "https://example.com\\evil" },
      { label: "Link", url: "http://0x7f000001/a" },
      { label: "Link", url: "http://2130706433/a" },
      { label: "Link", url: `NEHA:page/${PAGE}` },
      { label: "NEHA:page/1", url: "https://example.com" },
      { label: "neha:page/1", url: "https://example.com" },
    ]) {
      expect(
        parseTaskDetailCardInput(
          card(
            TASK_DETAIL_CARD_KIND,
            detailInput({ completed: [{ text: "One" }, { text: "Fact", link }] }),
          ),
        ),
        JSON.stringify(link),
      ).toBeNull();
    }
  });
});

describe("defensive task list and live text helpers", () => {
  it("detects empty task_list input and strips live text controls", () => {
    expect(
      taskListCardHasEmptyItems(card(TASK_LIST_CARD_KIND, { title: "Empty", items: [] })),
    ).toBe(true);
    expect(taskListCardHasEmptyItems(card(TASK_LIST_CARD_KIND, listInput()))).toBe(false);
    expect(taskListCardHasEmptyItems(card(TASK_DETAIL_CARD_KIND, detailInput()))).toBe(false);
    expect(sanitizeTaskStatusText(" a\u061c\u2028b\u2029c\u200b ", 80)).toBe("abc");
    expect(sanitizeTaskStatusText("abcdef", 3)).toBe("abc");
  });
});

describe("deriveTaskStatusPresentation", () => {
  const cases: Array<[string, Partial<TaskStatusEntryHydration>, string]> = [
    ["blocked", { state: "blocked" }, t("taskStatus.state.needsYou")],
    [
      "waiting activity",
      { state: "in_progress", activity: "waiting" },
      t("taskStatus.state.needsYou"),
    ],
    ["failed", { state: "failed" }, t("taskStatus.state.failed")],
    ["working", { state: "in_progress", activity: "running" }, t("taskStatus.state.working")],
    ["in progress", { state: "claimed", activity: "idle" }, t("taskStatus.state.inProgress")],
    ["ready", { state: "ready" }, t("taskStatus.state.ready")],
    ["draft", { state: "draft" }, t("taskStatus.state.draft")],
    ["completed", { state: "completed" }, t("taskStatus.state.completed")],
    ["canceled", { state: "canceled" }, t("taskStatus.state.canceled")],
  ];
  it("maps every v5 state on compact and list layouts", () => {
    for (const [name, overrides, word] of cases) {
      for (const layout of ["compact", "list"] as const) {
        const derived = deriveTaskStatusPresentation(entry(overrides), layout);
        expect(derived.stateKey).toBeTruthy();
        expect(taskStatusWord(derived), `${name}:${layout}`).toBe(word);
      }
    }
  });

  it("keeps detail on the five-state set and never shows the stale word there", () => {
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({ state: "in_progress", activity: "running" }),
          "detail",
        ),
      ),
    ).toBe(t("taskStatus.state.working"));
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({
            state: "in_progress",
            activity: "idle",
            last_activity: "2020-01-01T00:00:00.000Z",
          }),
          "detail",
        ),
      ),
    ).toBe(t("taskStatus.state.inProgress"));
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({ state: "in_progress", activity: "waiting" }),
          "detail",
        ),
      ),
    ).toBe(t("taskStatus.state.inProgress"));
    expect(
      taskStatusWord(deriveTaskStatusPresentation(entry({ state: "blocked" }), "detail")),
    ).toBe(t("taskStatus.state.needsYou"));
  });

  it("keeps an in_progress idle Task in progress while a wake is still pending", () => {
    const now = Date.parse("2026-01-02T12:00:00.000Z");
    const stalled = "2026-01-02T11:50:00.000Z";
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({
            state: "in_progress",
            activity: "idle",
            last_activity: stalled,
            next_wake_at: "2026-01-02T12:30:00.000Z",
          }),
          "compact",
          now,
        ),
      ),
    ).toBe(t("taskStatus.state.inProgress"));
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({
            state: "in_progress",
            activity: "idle",
            last_activity: stalled,
            next_wake_at: "2026-01-02T11:59:00.000Z",
          }),
          "compact",
          now,
        ),
      ),
    ).toBe(t("taskStatus.state.notRunningAt", { time: "10m ago" }));
  });

  it("treats an active soft summon as needs you at top priority", () => {
    const derived = deriveTaskStatusPresentation(
      entry({ state: "in_progress", activity: "idle", has_active_summon: true }),
      "list",
    );
    expect(taskStatusWord(derived)).toBe(t("taskStatus.state.needsYou"));
    expect(derived.sortRank).toBe(0);
  });

  it("never lets a soft summon revive a terminal Task", () => {
    const words: Array<[TaskState, string]> = [
      ["completed", t("taskStatus.state.completed")],
      ["failed", t("taskStatus.state.failed")],
      ["canceled", t("taskStatus.state.canceled")],
    ];
    for (const [state, word] of words) {
      for (const layout of ["compact", "list", "detail"] as const) {
        const derived = deriveTaskStatusPresentation(
          entry({ state, activity: "idle", has_active_summon: true }),
          layout,
        );
        expect(taskStatusWord(derived), `${state}:${layout}`).toBe(word);
        expect(derived.sortRank, `${state}:${layout}`).not.toBe(0);
      }
    }
  });

  it("marks only terminal archived Tasks", () => {
    for (const state of ["completed", "failed", "canceled"] as const) {
      expect(shouldShowArchivedTag(entry({ state, archived: true }))).toBe(true);
    }
    expect(shouldShowArchivedTag(entry({ state: "in_progress", archived: true }))).toBe(false);
    expect(shouldShowArchivedTag(entry({ state: "completed", archived: false }))).toBe(false);
  });

  it("derives waiting titles, stale silence, and unanswered thread rows", () => {
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({ state: "waiting", waiting_on_title: "Schema review", waiting_on_count: 1 }),
          "compact",
        ),
      ),
    ).toBe(t("taskStatus.state.waitingOne", { title: "Schema review" }));
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({ state: "waiting", waiting_on_title: "Schema review", waiting_on_count: 3 }),
          "compact",
        ),
      ),
    ).toBe(t("taskStatus.state.waitingMany", { title: "Schema review", count: 2 }));
    expect(
      taskStatusWord(deriveTaskStatusPresentation(entry({ state: "waiting" }), "compact")),
    ).toBe(t("taskStatus.state.waiting"));
    // zh counts the whole waiting set, matching the channel plaintext output.
    flush(() => setLocale("zh-CN"));
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({ state: "waiting", waiting_on_title: "Schema review", waiting_on_count: 3 }),
          "compact",
        ),
      ),
    ).toBe(t("taskStatus.state.waitingMany", { title: "Schema review", count: 3 }));
    flush(() => setLocale("en-US"));

    const now = Date.parse("2026-01-02T12:00:00.000Z");
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({
            state: "in_progress",
            activity: "idle",
            last_activity: "2026-01-02T11:50:01.000Z",
          }),
          "compact",
          now,
        ),
      ),
    ).toBe(t("taskStatus.state.inProgress"));
    const stalled = "2026-01-02T11:50:00.000Z";
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          entry({
            state: "in_progress",
            activity: "idle",
            last_activity: stalled,
          }),
          "compact",
          now,
        ),
      ),
    ).toBe(t("taskStatus.state.notRunningAt", { time: "10m ago" }));

    const thread = entry({
      kind: "thread",
      task: undefined,
      state: undefined,
      activity: "idle",
      no_replies_yet: true,
      last_activity: "2026-01-02T11:55:00.000Z",
    });
    expect(taskStatusWord(deriveTaskStatusPresentation(thread, "list", now))).toContain(
      "No replies yet",
    );
    expect(taskStatusWord(deriveTaskStatusPresentation(thread, "list", now))).toBe(
      t("taskStatus.thread.noRepliesAt", { time: "5m ago" }),
    );
    expect(taskStatusWord(deriveTaskStatusPresentation(thread, "list", now))).toBe(
      "No replies yet · 5m ago",
    );
    flush(() => setLocale("zh-CN"));
    expect(taskStatusWord(deriveTaskStatusPresentation(thread, "list", now))).toBe(
      "暂无回复 · 5分钟前",
    );
    flush(() => setLocale("en-US"));
    const justNow = entry({
      kind: "thread",
      task: undefined,
      state: undefined,
      activity: "idle",
      no_replies_yet: true,
      last_activity: "2026-01-02T11:59:50.000Z",
    });
    expect(taskStatusWord(deriveTaskStatusPresentation(justNow, "list", now))).toBe(
      "No replies yet · 1m ago",
    );
    expect(
      taskStatusWord(
        deriveTaskStatusPresentation(
          { ...thread, no_replies_yet: true, last_activity: undefined },
          "list",
          now,
        ),
      ),
    ).toBe(t("taskStatus.thread.noReplies"));
  });
});

describe("ordering, folding, assignee, and row reasons", () => {
  it("sorts by urgency, keeps ties stable, and honors preserve_order", () => {
    const rows = [
      { entry: entry({ task: TASK, state: "completed" }) },
      { entry: entry({ task: TASK2, state: "blocked" }) },
      { entry: entry({ task: TASK, state: "failed" }) },
      { entry: entry({ task: TASK2, state: "in_progress", activity: "running" }) },
    ];
    expect(sortTaskStatusListItems(rows).map((row) => row.entry.state)).toEqual([
      "blocked",
      "failed",
      "in_progress",
      "completed",
    ]);
    expect(
      sortTaskStatusListItems(rows, { preserveOrder: true }).map((row) => row.entry.state),
    ).toEqual(["completed", "blocked", "failed", "in_progress"]);
  });

  it("folds lists and detail completions with the contract thresholds", () => {
    expect(listVisibleCount(6, false)).toBe(6);
    expect(listVisibleCount(7, false)).toBe(4);
    expect(listVisibleCount(7, true)).toBe(7);
    expect(detailCompletedVisibleCount(3, false)).toBe(3);
    expect(detailCompletedVisibleCount(4, false)).toBe(4);
    expect(detailCompletedVisibleCount(5, false)).toBe(3);
    expect(detailCompletedVisibleCount(8, true)).toBe(8);
    expect(shouldShowListFooter(8, 8)).toBe(false);
    expect(shouldShowListFooter(9, 8)).toBe(true);
    expect(shouldShowListFooter(undefined, 8)).toBe(false);
  });

  it("applies the three assignee disambiguation rules", () => {
    expect(
      shouldShowAssignee({
        layout: "compact",
        entry: entry({ state: "completed", assignee_id: BOT }),
        currentChatBotId: BOT2,
      }),
    ).toBe(false);
    expect(
      shouldShowAssignee({
        layout: "compact",
        entry: entry({ state: "canceled", assignee_id: BOT }),
        currentChatBotId: BOT2,
      }),
    ).toBe(false);
    expect(
      shouldShowAssignee({
        layout: "compact",
        entry: entry({ assignee_id: BOT, group_bot_count: 2 }),
        currentChatBotId: BOT,
      }),
    ).toBe(true);
    expect(
      shouldShowAssignee({
        layout: "compact",
        entry: entry({ assignee_id: BOT, group_bot_count: 1 }),
        currentChatBotId: BOT,
      }),
    ).toBe(false);
    expect(
      shouldShowAssignee({
        layout: "compact",
        entry: entry({ assignee_id: BOT, group_bot_count: 1 }),
        currentChatBotId: BOT2,
      }),
    ).toBe(true);
    expect(
      shouldShowAssignee({
        layout: "compact",
        entry: entry({ assignee_id: BOT, group_bot_count: 1 }),
      }),
    ).toBe(false);
    expect(
      shouldShowAssignee({
        layout: "compact",
        entry: entry({ assignee_id: BOT, group_bot_count: 2 }),
      }),
    ).toBe(true);
    expect(
      shouldShowAssignee({
        layout: "list",
        entry: entry({ assignee_id: BOT, group_bot_count: 1 }),
        sameGroupAssigneeIds: [BOT],
      }),
    ).toBe(false);
    expect(
      shouldShowAssignee({
        layout: "list",
        entry: entry({ assignee_id: BOT, group_bot_count: 2 }),
        sameGroupAssigneeIds: [BOT, BOT2],
      }),
    ).toBe(true);
    expect(shouldShowAssignee({ layout: "detail", entry: entry({ assignee_id: BOT }) })).toBe(
      false,
    );
  });

  it("resolves one reason slot and gates task notes on live state and activity", () => {
    expect(
      resolveTaskStatusRowReason(
        entry({
          active_wait: { id: "w", kind: "approval", summary: "Approve restart" },
          state_reason: "Blocked",
        }),
        {
          note: "Old note",
          note_state: "in_progress",
        },
      ),
    ).toBe("Approve restart");
    expect(
      resolveTaskStatusRowReason(entry({ state_reason: "Blocked on review" }), {
        note: "Old note",
        note_state: "in_progress",
      }),
    ).toBe("Blocked on review");
    expect(
      resolveTaskStatusRowReason(entry(), { note: "Ready for review", note_state: "in_progress" }),
    ).toBe("Ready for review");
    expect(
      resolveTaskStatusRowReason(entry({ activity: "running" }), {
        note: "Ready for review",
        note_state: "in_progress",
      }),
    ).toBeNull();
    expect(
      resolveTaskStatusRowReason(entry({ state: "completed" }), {
        note: "Ready for review",
        note_state: "in_progress",
      }),
    ).toBeNull();
    expect(
      resolveTaskStatusRowReason(entry({ state: "claimed" }), {
        note: "Ready for review",
        note_state: "in_progress",
      }),
    ).toBeNull();
    expect(
      resolveTaskStatusRowReason(entry({ state: "completed" }), {
        note: "Done",
        note_state: "completed",
      }),
    ).toBe("Done");
    const thread = entry({ kind: "thread", task: undefined, state: undefined });
    expect(resolveTaskStatusRowReason(thread, { note: "No answer yet" })).toBe("No answer yet");
  });

  it("falls back to snapshot data and forwards wait pointers", () => {
    expect(
      fallbackTaskRefEntry({
        task: TASK,
        group: GROUP,
        thread: THREAD,
        title: "Ship",
        state: "blocked",
      }),
    ).toMatchObject({
      task: TASK,
      state: "blocked",
      activity: "idle",
    });
    expect(
      fallbackListItemEntry({ kind: "thread", group: GROUP, thread: THREAD, title: "Topic" }),
    ).toMatchObject({ kind: "thread", thread: THREAD, activity: "idle" });
    const wait = { id: "w", kind: "approval" as const, summary: "Approve" };
    expect(activeWaitPointer(entry({ active_wait: wait }))).toEqual(wait);
    expect(activeWaitPointer(entry())).toBeUndefined();
  });
});

describe("summary_bar parsing, buckets, ordering, and projection", () => {
  it("accepts an optional boolean summary_bar and rejects non-boolean values", () => {
    expect(parseTaskListCardInput(card(TASK_LIST_CARD_KIND, listInput()))?.summary_bar).toBe(
      undefined,
    );
    expect(
      parseTaskListCardInput(card(TASK_LIST_CARD_KIND, listInput({ summary_bar: false })))
        ?.summary_bar,
    ).toBeUndefined();
    expect(
      parseTaskListCardInput(card(TASK_LIST_CARD_KIND, listInput({ summary_bar: true })))
        ?.summary_bar,
    ).toBe(true);
    for (const bad of ["true", 1, null, {}]) {
      expect(
        parseTaskListCardInput(card(TASK_LIST_CARD_KIND, listInput({ summary_bar: bad }))),
      ).toBeNull();
    }
  });

  it("maps derived states into the five buckets without parsing translations", () => {
    const now = Date.parse("2027-01-01T12:00:00+08:00");
    const stalled = "2027-01-01T11:45:00+08:00";
    const bucket = (overrides: Partial<TaskStatusEntryHydration>) =>
      taskSummaryBucket(entry(overrides), now);
    expect(bucket({ state: "blocked" })).toBe("needs_you");
    expect(bucket({ state: "in_progress", activity: "waiting" })).toBe("needs_you");
    expect(bucket({ state: "in_progress", has_active_summon: true })).toBe("needs_you");
    expect(bucket({ state: "failed", has_active_summon: true })).toBe("failed");
    expect(bucket({ state: "in_progress", activity: "running" })).toBe("in_progress");
    expect(bucket({ state: "in_progress", activity: "idle" })).toBe("in_progress");
    expect(bucket({ state: "in_progress", activity: "idle", last_activity: stalled })).toBe(
      "in_progress",
    );
    expect(
      bucket({
        state: "in_progress",
        activity: "idle",
        last_activity: stalled,
        next_wake_at: "2027-01-01T12:30:00+08:00",
      }),
    ).toBe("in_progress");
    expect(
      bucket({
        kind: "thread",
        task: undefined,
        state: undefined,
        no_replies_yet: true,
        last_activity: stalled,
      }),
    ).toBe("in_progress");
    expect(bucket({ state: "waiting" })).toBe("backlog");
    expect(bucket({ state: "ready" })).toBe("backlog");
    expect(bucket({ state: "draft" })).toBeNull();
    expect(bucket({ state: "completed" })).toBe("completed");
    expect(bucket({ state: "canceled" })).toBeNull();
    expect(isTaskSummaryDraft(entry({ state: "draft" }), now)).toBe(true);
    expect(isTaskSummaryDraft(entry({ state: "canceled" }), now)).toBe(false);
  });

  it("orders summary rows by action priority while plain lists keep their old ranks", () => {
    const now = Date.parse("2027-01-01T12:00:00+08:00");
    const stalled = "2027-01-01T11:40:00+08:00";
    const rows = [
      { id: "done", entry: entry({ task: TASK, state: "completed" }) },
      { id: "ready", entry: entry({ task: TASK, state: "ready" }) },
      {
        id: "no-replies",
        entry: entry({ kind: "thread", task: undefined, state: undefined, no_replies_yet: true }),
      },
      {
        id: "not-running",
        entry: entry({
          task: TASK,
          state: "in_progress",
          activity: "idle",
          last_activity: stalled,
        }),
      },
      { id: "in-progress", entry: entry({ task: TASK, state: "in_progress", activity: "idle" }) },
      { id: "working", entry: entry({ task: TASK, state: "in_progress", activity: "running" }) },
      { id: "failed", entry: entry({ task: TASK, state: "failed" }) },
      { id: "waiting", entry: entry({ task: TASK, state: "waiting" }) },
      { id: "draft", entry: entry({ task: TASK, state: "draft" }) },
      { id: "needs-you", entry: entry({ task: TASK, state: "blocked" }) },
      { id: "canceled", entry: entry({ task: TASK, state: "canceled" }) },
    ];
    expect(sortTaskSummaryItems(rows, { nowMs: now }).map((row) => row.id)).toEqual([
      "needs-you",
      "failed",
      "working",
      "in-progress",
      "not-running",
      "no-replies",
      "waiting",
      "ready",
      "draft",
      "done",
      "canceled",
    ]);
    expect(taskSummarySortRank(entry({ state: "in_progress", activity: "running" }), now)).toBe(2);
    expect(taskSummarySortRank(entry({ state: "in_progress", activity: "idle" }), now)).toBe(3);
    expect(
      taskSummarySortRank(
        entry({ state: "in_progress", activity: "idle", last_activity: stalled }),
        now,
      ),
    ).toBe(4);
    expect(
      taskSummarySortRank(
        entry({ kind: "thread", task: undefined, state: undefined, no_replies_yet: true }),
        now,
      ),
    ).toBe(5);
    // The plain list still ranks no_replies (2) and not_running (3) above working (4).
    expect(
      sortTaskStatusListItems(
        [
          {
            id: "working",
            entry: entry({ task: TASK, state: "in_progress", activity: "running" }),
          },
          {
            id: "not-running",
            entry: entry({
              task: TASK,
              state: "in_progress",
              activity: "idle",
              last_activity: stalled,
            }),
          },
          {
            id: "no-replies",
            entry: entry({
              kind: "thread",
              task: undefined,
              state: undefined,
              no_replies_yet: true,
            }),
          },
        ],
        { nowMs: now },
      ).map((row) => row.id),
    ).toEqual(["no-replies", "not-running", "working"]);
  });

  it("projects the overview, urgent caps, done cap, drafts, and bucket views", () => {
    const now = Date.parse("2027-01-01T12:00:00+08:00");
    const row = (id: string, overrides: Partial<TaskStatusEntryHydration>) => ({
      id,
      entry: entry({ task: TASK, ...overrides }),
    });
    const rows = [
      row("w1", { state: "blocked" }),
      row("w2", { state: "in_progress", activity: "waiting" }),
      row("f1", { state: "failed" }),
      row("r1", { state: "in_progress", activity: "running" }),
      row("r2", { state: "in_progress", activity: "running" }),
      row("r3", { state: "in_progress", activity: "running" }),
      row("r4", { state: "in_progress", activity: "running" }),
      row("r5", { state: "in_progress", activity: "running" }),
      row("t1", { state: "waiting" }),
      row("t2", { state: "ready" }),
      row("t3", { state: "ready" }),
      row("d1", { state: "draft" }),
      row("d2", { state: "draft" }),
      ...Array.from({ length: 7 }, (_, index) => row(`c${index}`, { state: "completed" })),
    ];
    expect(taskSummaryCounts(rows, now)).toEqual({
      needs_you: 2,
      failed: 1,
      in_progress: 5,
      backlog: 3,
      completed: 7,
    });
    expect(TASK_SUMMARY_BUCKET_ORDER).toEqual([
      "needs_you",
      "failed",
      "in_progress",
      "backlog",
      "completed",
    ]);
    const overview = projectTaskSummary(rows, { bucket: null, expanded: false, nowMs: now });
    expect(overview.visible.map((item) => item.id)).toEqual(["w1", "w2", "f1", "r1", "r2"]);
    expect(overview.size).toBe(15);
    expect(overview.more).toBe(10);
    expect(overview.drafts.map((item) => item.id)).toEqual(["d1", "d2"]);
    expect(overview.showDrafts).toBe(false);
    expect(overview.visibleDrafts).toEqual([]);

    const todo = projectTaskSummary(rows, { bucket: "backlog", expanded: false, nowMs: now });
    expect(todo.visible.map((item) => item.id)).toEqual(["t1", "t2", "t3"]);
    expect(todo.showDrafts).toBe(true);
    expect(todo.visibleDrafts.map((item) => item.id)).toEqual(["d1", "d2"]);
    expect(todo.more).toBe(0);

    const completed = projectTaskSummary(rows, {
      bucket: "completed",
      expanded: false,
      nowMs: now,
    });
    expect(completed.visible).toHaveLength(7);
    expect(completed.visibleDrafts).toEqual([]);

    const urgent7 = [
      ...Array.from({ length: 2 }, (_, index) => row(`u${index}`, { state: "blocked" })),
      ...Array.from({ length: 5 }, (_, index) => row(`uf${index}`, { state: "failed" })),
      row("u-run", { state: "in_progress", activity: "running" }),
      row("u-todo", { state: "ready" }),
      row("u-done", { state: "completed" }),
    ];
    expect(
      projectTaskSummary(urgent7, { bucket: null, expanded: false, nowMs: now }).visible,
    ).toHaveLength(7);
    const urgent10 = [
      ...Array.from({ length: 10 }, (_, index) => row(`uf${index}`, { state: "failed" })),
      row("u-done", { state: "completed" }),
    ];
    expect(
      projectTaskSummary(urgent10, { bucket: null, expanded: false, nowMs: now }).visible,
    ).toHaveLength(8);

    const calmRows = [
      row("calm-run", { state: "in_progress", activity: "running" }),
      ...Array.from({ length: 5 }, (_, index) => row(`calm-d${index}`, { state: "completed" })),
    ];
    const calm = projectTaskSummary(calmRows, { bucket: null, expanded: false, nowMs: now });
    expect(calm.visible.map((item) => item.id)).toEqual(["calm-run", "calm-d0", "calm-d1"]);
    expect(calm.more).toBe(3);

    const onlyTodo = [row("only-t", { state: "ready" }), row("only-d", { state: "draft" })];
    const todoShown = projectTaskSummary(onlyTodo, { bucket: null, expanded: false, nowMs: now });
    expect(todoShown.visible.map((item) => item.id)).toEqual(["only-t"]);
    expect(todoShown.showDrafts).toBe(true);
    expect(todoShown.visibleDrafts.map((item) => item.id)).toEqual(["only-d"]);
  });

  it("formats completed calendar-day labels from the shared helpers", () => {
    const now = new Date("2027-01-01T12:00:00+08:00");
    expect(taskCompletedTimeLabel("2027-01-01T08:12:00+08:00", now, "Asia/Shanghai")).toBe(
      "Today 08:12",
    );
    expect(taskCompletedTimeLabel("2026-12-31T21:40:00+08:00", now, "Asia/Shanghai")).toBe(
      "Yesterday 21:40",
    );
    expect(taskCompletedTimeLabel(undefined, now, "Asia/Shanghai")).toBe("");
    expect(taskCompletedTimeLabel("not a date", now, "Asia/Shanghai")).toBe("");
    expect(taskCompletedTimeLabel("2026-12-29T09:05:00+08:00", now, "Asia/Shanghai")).toContain(
      "Dec 29",
    );
  });
});
