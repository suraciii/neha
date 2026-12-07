import { describe, expect, it } from "vitest";
import type { AutomationView, RecordEvent } from "@/shared/api";
import {
  applyAutomationEvent,
  automationNext,
  automationRelative,
  automationWhen,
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
  };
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
    expect(automationWhen({ kind: "schedule" }, "UTC", "en-US")).toBe("");
  });

  it("shows relative and absolute next-run times deterministically", () => {
    const now = Date.parse("2026-01-08T00:00:00.000Z");
    expect(automationRelative("2026-01-08T02:00:00.000Z", now, "en-US")).toBe("in 2 hours");
    const text = automationNext("2026-01-08T02:00:00.000Z", "UTC", "en-US", now);
    expect(text).toContain("in 2 hours");
    expect(text).toContain("02:00");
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
});
