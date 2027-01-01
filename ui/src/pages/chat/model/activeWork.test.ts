import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BotActiveRunsResult, Commands, RunListItem } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import {
  activeCounts,
  activeGroupOf,
  canAdjustLimit,
  conversationName,
  countParts,
  countsLabel,
  createActiveWorkController,
  historyDuration,
  historyTimeLabel,
  isAggregate,
  isAggregateAt,
  isSoloAt,
  isSoloCurrent,
  originTag,
  queueDetail,
  resultIconOf,
  resultKindOf,
  resultLabelOf,
  runTitle,
  shortDuration,
  stepLabel,
  waitingIcon,
  waitingLabel,
} from "./activeWork";

function run(overrides: Partial<RunListItem> = {}): RunListItem {
  return {
    run: "r1",
    chat: "h1",
    bot: "b1",
    message: "m1",
    origin: "user",
    status: "running",
    action_count: 0,
    has_reasoning: false,
    has_details: false,
    total_tokens: 0,
    ...overrides,
  };
}

function result(overrides: Partial<BotActiveRunsResult> = {}): BotActiveRunsResult {
  return {
    bot: "b1",
    executing_main: 3,
    max_concurrent_runs_per_bot: 3,
    queued_main: 4,
    waiting_main: 1,
    opaque_busy_count: 0,
    runs: [],
    ...overrides,
  };
}

async function settle(): Promise<void> {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
}

afterEach(() => {
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
});

describe("active work classification", () => {
  it("puts waiting, executing, and recovering or offline Runs in their groups", () => {
    expect(activeGroupOf(run({ status: "waiting" }))).toBe("waiting");
    expect(activeGroupOf(run({ status: "queued" }))).toBe("queued");
    expect(activeGroupOf(run({ status: "running", queue_reason: "slot" }))).toBe("queued");
    expect(activeGroupOf(run({ status: "running", queue_reason: "prior_turn" }))).toBe("queued");
    expect(activeGroupOf(run({ status: "running", queue_reason: "recovering" }))).toBe("queued");
    expect(activeGroupOf(run({ status: "running", queue_reason: "computer_offline" }))).toBe(
      "queued",
    );
    expect(activeGroupOf(run({ status: "running" }))).toBe("running");
  });

  it("counts only executing Runs against the limit and keeps the full vocabulary", () => {
    const data = result();
    expect(activeCounts(data)).toMatchObject({
      waiting: 1,
      executing: 3,
      queued: 4,
      limit: 3,
      full: true,
      busy: true,
      total: 8,
      ratio: "3/3",
    });
    expect(countParts(data, false)).toEqual([
      { kind: "waiting", value: "1" },
      { kind: "running", value: "3/3" },
      { kind: "queued", value: "4" },
    ]);
    expect(countParts(data, true)).toEqual([
      { kind: "running", value: "3/3" },
      { kind: "queued", value: "4" },
    ]);
    expect(countsLabel(data)).toBe("Waiting 1 · Running 3/3 · Queued 4");
    expect(countsLabel(data, true)).toBe("Offline · Waiting 1 · Running 3/3 · Queued 4");
  });

  it("keeps waiting-only headers honest and omits the green mark when nothing runs", () => {
    const data = result({
      executing_main: 0,
      queued_main: 0,
      waiting_main: 1,
      max_concurrent_runs_per_bot: 3,
    });
    expect(activeCounts(data).busy).toBe(false);
    expect(countParts(data, true)).toEqual([{ kind: "waiting", value: "1" }]);
    expect(countsLabel(data)).toBe("Waiting 1");
  });

  it("shows a partial Bot without a busy ratio and a full or queued Bot with it", () => {
    expect(
      countParts(result({ executing_main: 2, queued_main: 0, waiting_main: 0 }), true),
    ).toEqual([{ kind: "running", value: "2" }]);
    expect(
      countParts(result({ executing_main: 3, queued_main: 4, waiting_main: 0 }), true),
    ).toEqual([
      { kind: "running", value: "3/3" },
      { kind: "queued", value: "4" },
    ]);
    expect(
      countParts(result({ executing_main: 1, queued_main: 1, waiting_main: 0 }), true),
    ).toEqual([
      { kind: "running", value: "1/3" },
      { kind: "queued", value: "1" },
    ]);
  });

  it("distinguishes the solo current Run from aggregate work", () => {
    const solo = result({
      executing_main: 1,
      queued_main: 0,
      waiting_main: 0,
      runs: [run({ chat: "h1" })],
    });
    expect(isSoloCurrent(solo, "h1")).toBe(true);
    expect(isSoloCurrent(solo, "h2")).toBe(false);
    expect(isSoloCurrent(solo, null)).toBe(false);
    expect(isAggregate(solo, "h1")).toBe(false);
    expect(isAggregate(solo, "h2")).toBe(true);
    expect(isSoloAt(solo, { chat: "h1", thread: null })).toBe(true);
    expect(isAggregateAt(solo, { chat: "h1", thread: "t1" })).toBe(true);
    expect(isAggregateAt(solo, null)).toBe(true);
    const opaque = result({
      executing_main: 1,
      queued_main: 0,
      waiting_main: 0,
      opaque_busy_count: 1,
      runs: [],
    });
    expect(isAggregate(opaque, "h1")).toBe(true);
  });

  it("labels rows, steps, waits, origins, and results", () => {
    expect(runTitle(run({ title: "Refactor billing lock" }))).toBe("Refactor billing lock");
    expect(runTitle(run({ conversation_name: "Releases" }))).toBe("Releases");
    expect(runTitle(run())).toBe("Chat");
    expect(conversationName(run())).toBe("Chat");
    expect(stepLabel(run({ current_step_label: "Shell" }))).toBe("Shell");
    expect(stepLabel(run({ current_step_kind: "command" }))).toBe("Command");
    expect(stepLabel(run({ current_step_kind: "browsing" }))).toBe("Browsing");
    expect(stepLabel(run({ current_step_kind: "editing" }))).toBe("Editing");
    expect(stepLabel(run())).toBe("Thinking");
    expect(waitingLabel("approval")).toBe("Approval");
    expect(waitingLabel("question")).toBe("Question");
    expect(waitingLabel("credential")).toBe("Credential");
    expect(waitingLabel("control")).toBe("Screen");
    expect(waitingIcon("question")).toBe("message");
    expect(waitingIcon("credential")).toBe("key");
    expect(waitingIcon("control")).toBe("monitor");
    expect(waitingIcon("approval")).toBe("shield");
    expect(originTag(run({ origin: "automation" }))).toEqual({ icon: "routine", label: "Auto" });
    expect(originTag(run({ origin: "process_event" }))).toEqual({
      icon: "terminal",
      label: "Process",
    });
    expect(originTag(run())).toBeNull();
    expect(shortDuration(5_000)).toBe("5s");
    expect(shortDuration(180_000)).toBe("3m");
    expect(shortDuration(undefined)).toBe("");
    expect(resultKindOf(run({ status: "succeeded" }))).toBe("completed");
    expect(resultKindOf(run({ status: "failed" }))).toBe("failed");
    expect(resultKindOf(run({ status: "cancelled", started_at: "2026-01-01T00:00:00Z" }))).toBe(
      "stopped",
    );
    expect(resultKindOf(run({ status: "cancelled" }))).toBe("canceled");
    expect(resultLabelOf("failed")).toBe("Failed");
    expect(resultLabelOf("completed")).toBe("Completed");
    expect(resultIconOf("completed")).toBe("check");
    expect(resultIconOf("failed")).toBe("alert");
    expect(resultIconOf("stopped")).toBe("minus");
    expect(queueDetail(run({ queue_reason: "slot", position: 2 })).text).toBe("#2");
    expect(queueDetail(run({ queue_reason: "prior_turn" })).text).toBe("Prior turn");
    expect(queueDetail(run({ queue_reason: "recovering" })).icon).toBe("repeat");
    expect(queueDetail(run({ queue_reason: "computer_offline", computer_name: "pluto" }))).toEqual({
      icon: "monitor",
      text: "pluto offline",
    });
  });

  it("offers the limit entry only to an online administrator at capacity with queued work", () => {
    const full = result();
    expect(canAdjustLimit(full, true, false)).toBe(true);
    expect(canAdjustLimit(full, false, false)).toBe(false);
    expect(canAdjustLimit(full, true, true)).toBe(false);
    expect(canAdjustLimit(result({ queued_main: 0 }), true, false)).toBe(false);
    expect(canAdjustLimit(result({ executing_main: 2 }), true, false)).toBe(false);
  });

  it("keeps the bilingual active work copy", () => {
    setLocale("en-US");
    expect(t("active.queue.private", { ratio: "3/3" })).toBe("Queued · 3/3");
    expect(t("active.queue.group", { name: "Neha Dev", ratio: "3/3" })).toBe(
      "Neha Dev · Queued 3/3",
    );
    expect(t("active.queue.group_plain", { name: "Neha Dev" })).toBe("Neha Dev · Queued");
    expect(t("active.queue.ahead", { count: 2 })).toBe("Queued · 2 ahead");
    expect(t("active.offline")).toBe("Offline");
    expect(t("active.count.waiting")).toBe("Waiting");
    expect(t("active.count.running")).toBe("Running");
    expect(t("active.count.queued")).toBe("Queued");
    expect(t("active.action.details")).toBe("Details");
    expect(t("active.action.cancel")).toBe("Cancel");
    expect(t("active.confirm.stop")).toBe("Stop run?");
    expect(t("active.limit", { limit: 3 })).toBe("Limit 3");
    expect(t("active.other", { count: 1 })).toBe("Other · 1");
    flush(() => setLocale("zh-CN"));
    expect(t("active.queue.private", { ratio: "3/3" })).toBe("排队 · 3/3");
    expect(t("active.queue.group", { name: "Neha Dev", ratio: "3/3" })).toBe("Neha Dev · 排队 3/3");
    expect(t("active.queue.group_plain", { name: "Neha Dev" })).toBe("Neha Dev · 排队");
    expect(t("active.queue.ahead", { count: 2 })).toBe("排队 · 前 2");
    expect(t("active.offline")).toBe("已离线");
    expect(t("active.count.waiting")).toBe("待处理");
    expect(t("active.count.running")).toBe("处理中");
    expect(t("active.count.queued")).toBe("排队中");
    expect(t("active.action.details")).toBe("查看过程");
    expect(t("active.action.cancel")).toBe("取消排队");
    expect(t("active.confirm.stop")).toBe("确认停止？");
    expect(t("active.limit", { limit: 3 })).toBe("并发上限 3");
    expect(t("active.other", { count: 1 })).toBe("其他会话 · 1");
  });
});

describe("createActiveWorkController", () => {
  it("loads one Bot, ignores malformed answers, reconciles on reconnect, and removes optimistically", async () => {
    const first = result({
      queued_main: 1,
      runs: [run({ run: "r9", status: "queued", queue_reason: "slot", position: 1 })],
    });
    const answer = vi
      .fn()
      .mockResolvedValueOnce(first)
      .mockResolvedValueOnce({ malformed: true })
      .mockResolvedValueOnce(first)
      .mockResolvedValueOnce(first);
    const commands = { command: answer } as unknown as Commands;
    let dispose!: () => void;
    let controller!: ReturnType<typeof createActiveWorkController>;
    let setBot!: (bot: string | null) => void;
    let setUncertain!: (value: boolean) => void;
    createRoot((stop) => {
      dispose = stop;
      const [bot, writeBot] = createSignal<string | null>("b1");
      const [uncertain, writeUncertain] = createSignal(false);
      setBot = writeBot;
      setUncertain = writeUncertain;
      controller = createActiveWorkController({
        commands,
        botId: bot,
        uncertain,
      });
    });
    flush();
    await settle();
    expect(answer).toHaveBeenCalledWith("bot_active_runs", { bot: "b1" });
    expect(controller.data()).toEqual(first);

    // A malformed answer keeps the last good snapshot.
    setUncertain(true);
    flush();
    setUncertain(false);
    flush();
    await settle();
    expect(answer).toHaveBeenCalledTimes(2);
    expect(controller.data()).toEqual(first);

    // Reconnect reconciles again and removeRun hides the row before the read answers.
    setUncertain(true);
    flush();
    setUncertain(false);
    flush();
    await settle();
    expect(answer).toHaveBeenCalledTimes(3);
    controller.removeRun(first.runs[0]!);
    flush();
    expect(controller.data()?.runs).toEqual([]);
    expect(controller.data()?.queued_main).toBe(0);
    await settle();
    expect(answer).toHaveBeenCalledTimes(4);
    expect(controller.data()?.runs).toEqual([]);

    setBot("b2");
    flush();
    expect(controller.data()).toBeNull();
    dispose();
  });
});

describe("activity history formatting", () => {
  it("formats durations with nonzero seconds kept and missing values empty", () => {
    setLocale("en-US");
    expect(historyDuration(16_000)).toBe("16s");
    expect(historyDuration(137_000)).toBe("2m 17s");
    expect(historyDuration(3_381_000)).toBe("56m 21s");
    expect(historyDuration(3_900_000)).toBe("1h 5m");
    expect(historyDuration(120_000)).toBe("2m");
    expect(historyDuration(3_600_000)).toBe("1h");
    expect(historyDuration(undefined)).toBe("");
    expect(historyDuration(Number.NaN)).toBe("");
  });

  it("names calendar days relative to today in the viewer's zone", () => {
    const now = new Date("2026-12-31T03:04:00.000Z");
    const tz = "Asia/Shanghai";
    expect(historyTimeLabel("2026-12-31T02:04:00+08:00", now, tz, "en-US")).toBe("02:04");
    expect(historyTimeLabel("2026-12-30T23:37:00+08:00", now, tz, "en-US")).toBe("Yesterday 23:37");
    expect(historyTimeLabel("2026-12-29T09:12:00+08:00", now, tz, "en-US")).toBe("Dec 29 09:12");
    expect(historyTimeLabel("2025-12-30T09:12:00+08:00", now, tz, "en-US")).toBe(
      "Dec 30, 2025 09:12",
    );
    expect(historyTimeLabel("2026-12-30T23:37:00+08:00", now, tz, "zh-CN")).toBe("昨天 23:37");
    expect(historyTimeLabel("2026-12-29T09:12:00+08:00", now, tz, "zh-CN")).toBe(
      "12 月 29 日 09:12",
    );
    expect(historyTimeLabel("2025-12-30T09:12:00+08:00", now, tz, "zh-CN")).toBe(
      "2025 年 12 月 30 日 09:12",
    );
    expect(historyTimeLabel(undefined, now, tz, "en-US")).toBe("");
    expect(historyTimeLabel("not a time", now, tz, "en-US")).toBe("");
  });

  it("falls back to the reader's clock for an unknown time zone", () => {
    const now = new Date("2026-12-31T03:04:00.000Z");
    const localZone = new Intl.DateTimeFormat().resolvedOptions().timeZone;
    expect(historyTimeLabel("2026-12-29T09:12:00+08:00", now, "Not/AZone", "en-US")).toBe(
      historyTimeLabel("2026-12-29T09:12:00+08:00", now, localZone, "en-US"),
    );
  });
});
