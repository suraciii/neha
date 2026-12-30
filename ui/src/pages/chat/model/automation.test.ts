import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type { AutomationView, RecordEvent } from "@/shared/api";
import { setTimeZonePreference } from "@/shared/lib/format";
import {
  applyAutomationEvent,
  automationNext,
  automationRelative,
  automationWhen,
  automationWorkdayHint,
} from "./automation";

function work(overrides: Partial<AutomationView> = {}): AutomationView {
  return {
    work: "sw1",
    bot: "b1",
    conversation: "h1",
    creator: "u1",
    name: "Report",
    trigger: { kind: "schedule", daily: { time: "09:00" } },
    prompt: "Write it.",
    time_zone: "UTC",
    paused: false,
    done: false,
    next_due: null,
    failures: 0,
    webhook_secret_configured: false,
    webhook_queued_count: 0,
    seq: "1",
    ...overrides,
  };
}

function event(kind: RecordEvent["kind"], data: Record<string, unknown>): RecordEvent {
  return {
    kind,
    data,
    seq: "2",
    version: 1,
    at: "2026-01-08T09:00:01.000Z",
    author: { kind: "user", id: "u1" },
    acting: "u1",
  } as unknown as RecordEvent;
}

describe("Automation formatting", () => {
  it("words every trigger in the creation time zone", () => {
    expect(automationWhen({ kind: "schedule", daily: { time: "09:00" } }, "UTC", "en-US")).toBe(
      "Every day at 09:00",
    );
    expect(
      automationWhen(
        { kind: "schedule", weekly: { weekdays: ["mon", "wed", "fri"], time: "08:30" } },
        "UTC",
        "en-US",
      ),
    ).toBe("Every Monday, Wednesday and Friday at 08:30");
    expect(
      automationWhen({ kind: "schedule", monthly: { day: 31, time: "17:45" } }, "UTC", "en-US"),
    ).toBe("On day 31 of every month at 17:45");
    expect(automationWhen({ kind: "schedule", every_seconds: 900 }, "UTC", "en-US")).toBe(
      "Every 15 minutes",
    );
    expect(automationWhen({ kind: "schedule", every_seconds: 5_400 }, "UTC", "en-US")).toBe(
      "Every 90 minutes",
    );
    expect(automationWhen({ kind: "schedule", every_seconds: 3_600 }, "UTC", "en-US")).toBe(
      "Every hour",
    );
    expect(automationWhen({ kind: "schedule", every_seconds: 10_800 }, "UTC", "en-US")).toBe(
      "Every 3 hours",
    );
    expect(
      automationWhen(
        { kind: "schedule", at: "2026-01-05T14:30:00.000Z" },
        "America/New_York",
        "en-US",
      ),
    ).toContain("09:30");
    expect(
      automationWhen(
        { kind: "watch", command: "git status --short", every_seconds: 900 },
        "UTC",
        "en-US",
      ),
    ).toBe("Every 15 minutes, watching git status --short");
    expect(automationWhen({ kind: "webhook", auth_mode: "bearer" }, "UTC", "en-US")).toBe(
      "When an authenticated external request arrives",
    );
    expect(
      automationWhen({ kind: "webhook", auth_mode: "standard_webhooks" }, "UTC", "zh-CN"),
    ).toBe("收到经过身份验证的外部请求时");
    expect(automationWhen({ kind: "schedule" }, "UTC", "en-US")).toBe("");
  });

  it("shows relative and absolute next-run times deterministically", () => {
    const now = Date.parse("2026-01-08T00:00:00.000Z");
    expect(automationRelative("2026-01-08T02:00:00.000Z", now, "en-US")).toBe("in 2 hours");
    const text = automationNext("2026-01-08T02:00:00.000Z", "UTC", "en-US", now);
    expect(text).toContain("in 2 hours");
    expect(text).toContain("02:00");
  });

  it("words workday schedules and notes an unlisted calendar year", () => {
    const workdays = {
      kind: "schedule" as const,
      workdays: { calendar: "CN", time: "07:30" },
    };
    expect(automationWhen(workdays, "Asia/Shanghai", "zh-CN")).toBe("中国工作日 07:30（含调休）");
    expect(automationWhen(workdays, "Asia/Shanghai", "en-US")).toBe(
      "China workdays at 07:30 (adjusted days included)",
    );
    expect(
      automationWorkdayHint(workdays, "2027-12-30T23:30:00.000Z", "Asia/Shanghai", "zh-CN"),
    ).toBeNull();
    expect(
      automationWorkdayHint(workdays, "2028-01-03T07:30:00.000Z", "Asia/Shanghai", "zh-CN"),
    ).toBe("该年份法定节假日表尚未更新，暂按周一至周五执行");
    expect(
      automationWorkdayHint(workdays, "2028-01-03T07:30:00.000Z", "Asia/Shanghai", "en-US"),
    ).toContain("public-holiday table");
    expect(
      automationWorkdayHint(
        { kind: "schedule", daily: { time: "07:30" } },
        "2028-01-03T07:30:00.000Z",
        "Asia/Shanghai",
        "zh-CN",
      ),
    ).toBeNull();
    expect(automationWorkdayHint(workdays, null, "Asia/Shanghai", "zh-CN")).toBeNull();
    expect(
      automationWorkdayHint(
        { kind: "webhook", auth_mode: "bearer" },
        "2028-01-03T07:30:00.000Z",
        "Asia/Shanghai",
        "zh-CN",
      ),
    ).toBeNull();
  });

  it("trusts the server's workday_calendar_known before the builtin year range", () => {
    const workdays = {
      kind: "schedule" as const,
      workdays: { calendar: "CN", time: "07:30" },
    };
    const hint = "该年份法定节假日表尚未更新，暂按周一至周五执行";
    const nextDue2028 = "2028-01-03T07:30:00.000Z";
    const nextDue2026 = "2026-01-05T07:30:00.000Z";
    // A Space with a 2028 calendar override answers true; an older Space that
    // omits the field keeps the builtin 2025..2027 range and still warns.
    expect(automationWorkdayHint(workdays, nextDue2028, "Asia/Shanghai", "zh-CN", true)).toBeNull();
    expect(automationWorkdayHint(workdays, nextDue2028, "Asia/Shanghai", "zh-CN")).toBe(hint);
    expect(automationWorkdayHint(workdays, nextDue2028, "Asia/Shanghai", "zh-CN", null)).toBe(hint);
    // A server answer of false is authoritative even inside the builtin range.
    expect(automationWorkdayHint(workdays, nextDue2028, "Asia/Shanghai", "zh-CN", false)).toBe(
      hint,
    );
    expect(automationWorkdayHint(workdays, nextDue2026, "Asia/Shanghai", "zh-CN", false)).toBe(
      hint,
    );
    expect(automationWorkdayHint(workdays, nextDue2026, "Asia/Shanghai", "zh-CN", true)).toBeNull();
    expect(automationWorkdayHint(workdays, nextDue2028, "Asia/Shanghai", "en-US", false)).toContain(
      "public-holiday table",
    );
    // Only a CN workday calendar has a table the server can know.
    expect(
      automationWorkdayHint(
        { kind: "schedule", daily: { time: "07:30" } },
        nextDue2028,
        "Asia/Shanghai",
        "zh-CN",
        false,
      ),
    ).toBeNull();
    expect(
      automationWorkdayHint(
        { kind: "schedule", workdays: { calendar: "US", time: "07:30" } },
        nextDue2028,
        "Asia/Shanghai",
        "zh-CN",
        false,
      ),
    ).toBeNull();
  });

  it("falls back to the reader's display zone when a saved zone is unknown", () => {
    flush(() => setTimeZonePreference("Asia/Tokyo"));
    try {
      // 2026-01-05T14:30Z is 23:30 in the reader's zone (UTC+9).
      expect(
        automationWhen({ kind: "schedule", at: "2026-01-05T14:30:00.000Z" }, "Not/A_Zone", "en-US"),
      ).toContain("23:30");
    } finally {
      flush(() => setTimeZonePreference("system"));
    }
  });
});

describe("Automation events", () => {
  it("adds, updates, auto-pauses, and removes the matching row", () => {
    const added = applyAutomationEvent(
      [],
      event("neha.automation.added", {
        work: "sw1",
        bot: "b1",
        conversation: "h1",
        creator: "u1",
        name: "Report",
        trigger: { kind: "schedule", daily: { time: "09:00" } },
        prompt: "Write it.",
        time_zone: "UTC",
      }),
    );
    expect(added).toHaveLength(1);
    expect(added[0]?.next_due).toBeNull();

    const updated = applyAutomationEvent(
      added,
      event("neha.automation.updated", { work: "sw1", name: "Daily report", paused: true }),
    );
    expect(updated[0]).toMatchObject({ name: "Daily report", paused: true, next_due: null });

    const paused = applyAutomationEvent(
      updated,
      event("neha.automation.auto_paused", { work: "sw1", failures: 5 }),
    );
    expect(paused[0]).toMatchObject({ paused: true, failures: 5 });

    const removed = applyAutomationEvent(paused, event("neha.automation.removed", { work: "sw1" }));
    expect(removed).toEqual([]);
  });

  it("finishes a one-time row when its Firing arrives", () => {
    const rows = [
      work({ trigger: { kind: "schedule", at: "2026-01-08T09:00:00.000Z" }, next_due: "later" }),
    ];
    const next = applyAutomationEvent(
      rows,
      event("neha.automation.fired", {
        work: "sw1",
        scheduled_at: "2026-01-08T09:00:00.000Z",
        outcome: { kind: "started", run: "sr1" },
      }),
    );
    expect(next[0]).toMatchObject({ done: true, next_due: null });
  });

  it("keeps a Webhook trigger through its add event and drops stale secret state on a mode change", () => {
    const added = applyAutomationEvent(
      [],
      event("neha.automation.added", {
        work: "sw1",
        bot: "b1",
        conversation: "h1",
        creator: "u1",
        name: "Deploy hook",
        trigger: { kind: "webhook", auth_mode: "bearer" },
        prompt: "Write the release notes.",
        time_zone: "UTC",
      }),
    );
    expect(added[0]?.trigger).toEqual({ kind: "webhook", auth_mode: "bearer" });
    expect(added[0]).toMatchObject({
      webhook_secret_configured: false,
      webhook_queued_count: 0,
    });
    const addedRow = added[0];
    if (!addedRow) throw new Error("missing added row");
    expect(automationWhen(addedRow.trigger, "UTC", "en-US")).toBe(
      "When an authenticated external request arrives",
    );

    const configured = [
      work({
        trigger: { kind: "webhook", auth_mode: "bearer" },
        webhook_secret_configured: true,
        webhook_queued_count: 2,
      }),
    ];
    const switched = applyAutomationEvent(
      configured,
      event("neha.automation.updated", {
        work: "sw1",
        trigger: { kind: "webhook", auth_mode: "standard_webhooks" },
      }),
    );
    expect(switched[0]?.trigger).toEqual({ kind: "webhook", auth_mode: "standard_webhooks" });
    expect(switched[0]).toMatchObject({
      webhook_secret_configured: false,
      webhook_queued_count: 0,
    });
  });
});
