import { describe, expect, it } from "vitest";
import type {
  Approval,
  ApprovalAudienceView,
  AttentionEntry,
  Group,
  RunActivity,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { messageOf } from "@/test/builders";
import {
  resolveApprovalThread,
  resolveApprovalThreadSource,
  resolveApprovalThreadTitle,
  waitingByThread,
} from "./threadWaiting";

function group(overrides: Partial<Group> = {}): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
    status: "idle",
    active_runs: [],
    ...overrides,
  };
}

function approval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval: "a1",
    run: "r1",
    bot: "b1",
    chat: "g1",
    action: "act1",
    step: 1,
    tool: "shell",
    summary: "printf hi",
    reason: "rule",
    rule: null,
    ...overrides,
  };
}

function audience(overrides: Partial<ApprovalAudienceView> = {}): ApprovalAudienceView {
  return {
    approval: "a1",
    conversation: "g1",
    bot: "b1",
    tool: "shell",
    action: "act1",
    cautions: [],
    waiting_on: "u1",
    decided: null,
    expired: false,
    can_answer: true,
    ...overrides,
  };
}

function activity(run: string, action: string, threadId?: string): RunActivity {
  return {
    run,
    step: 1,
    actions: [{ action } as RunActivity["actions"][number]],
    plan: [],
    files: [],
    error: null,
    usage: null,
    ...(threadId === undefined ? {} : { threadId }),
  };
}

function task(thread: string, title: string, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: `tk-${thread}`,
    group: "g1",
    root_message: thread,
    thread,
    title,
    owner: "u1",
    assignee: "b1",
    tags: [],
    needs: [],
    state: "in_progress",
    active_run: null,
    claimed_by: "b1",
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: "1",
    ...overrides,
  };
}

function summary(thread: string, preview: string): ThreadSummary {
  return {
    thread: {
      id: thread,
      chat: "g1",
      author: { kind: "user", id: "u1" },
      preview,
      created: "2026-01-01T00:00:00.000Z",
      created_seq: thread,
      reply_count: 1,
      participants: [{ kind: "user", id: "u1" }],
      last_activity: "2026-01-01T00:00:00.000Z",
      last_activity_seq: thread,
    },
    status: "idle",
  };
}

describe("resolveApprovalThread", () => {
  it("prefers the card's explicit Thread over every Run mapping", () => {
    const card = approval({ thread: "t-explicit", run: "r1" });
    expect(
      resolveApprovalThread(card, {
        group: group({
          active_runs: [{ run: "r1", bot: "b1", thread_id: "t-active", status: "running" }],
        }),
        runThreadOf: () => "t-live",
      }),
    ).toBe("t-explicit");
  });

  it("falls back to the live Run registry and then the Group's active Runs", () => {
    const card = approval({ run: "r1" });
    expect(resolveApprovalThread(card, { group: group(), runThreadOf: () => "t-live" })).toBe(
      "t-live",
    );
    expect(
      resolveApprovalThread(card, {
        group: group({
          active_runs: [{ run: "r1", bot: "b1", thread_id: "t-active", status: "running" }],
        }),
      }),
    ).toBe("t-active");
    expect(resolveApprovalThread(card, { group: group() })).toBeNull();
  });

  it("matches an older audience projection's action to its Run activity", () => {
    const card = audience({ action: "act-old", conversation: "g1" });
    expect(
      resolveApprovalThread(card, {
        group: group(),
        activities: [activity("r-old", "act-old")],
        runThreadOf: (run) => (run === "r-old" ? "t-from-activity" : undefined),
      }),
    ).toBe("t-from-activity");
    expect(
      resolveApprovalThread(card, {
        group: group(),
        activities: [activity("r-old", "act-old", "t-activity-thread")],
      }),
    ).toBe("t-activity-thread");
    expect(
      resolveApprovalThread(card, {
        group: group(),
        activities: [activity("r-other", "act-other")],
        runThreadOf: () => "t-wrong",
      }),
    ).toBeNull();
  });

  it("returns null instead of guessing when no Thread is known", () => {
    expect(resolveApprovalThread(audience(), { group: group() })).toBeNull();
    expect(resolveApprovalThread(approval(), { group: null })).toBeNull();
  });

  it("attributes an Approval through a Thread summary's background Run when active Runs miss", () => {
    const card = approval({ run: "r-bg" });
    const withBackground: ThreadSummary = {
      ...summary("t-bg", "Background topic"),
      background: [{ subagent: "s1", title: "Research", status: "running", run: "r-bg" }],
    };
    const entry: AttentionEntry = {
      kind: "approval",
      approval: card,
      conversation: group(),
      conversationId: "g1",
      bot: "b1",
      botName: "Scout",
      detail: "Shell command",
      waitingOn: "u1",
    };
    expect(resolveApprovalThread(card, { group: group(), summaries: [withBackground] })).toBe(
      "t-bg",
    );
    expect(
      waitingByThread({
        group: group(),
        messages: [],
        entries: [entry],
        summaries: [withBackground],
      }).has("t-bg"),
    ).toBe(true);
    expect(waitingByThread({ group: group(), messages: [], entries: [entry] }).size).toBe(0);
  });
});

describe("resolveApprovalThreadTitle", () => {
  it("prefers a bound Task title, ignores canceled Tasks, then uses the summary and root previews", () => {
    const context = {
      tasks: [
        task("t1", "Canceled title", { state: "canceled" }),
        task("t1", "Ship **launch** notes"),
      ],
      summaries: [summary("t1", "Summary preview")],
      messages: [messageOf({ id: "t1", text: "Root preview" })],
    };
    expect(resolveApprovalThreadTitle("t1", context)).toBe("Ship launch notes");
    expect(
      resolveApprovalThreadTitle("t1", {
        ...context,
        tasks: [task("t1", "Canceled title", { state: "canceled" })],
      }),
    ).toBe("Summary preview");
    expect(
      resolveApprovalThreadTitle("t1", {
        summaries: [],
        messages: [messageOf({ id: "t1", text: "Root preview" })],
      }),
    ).toBe("Root preview");
  });

  it("cleans control and bidi characters from resolved titles", () => {
    expect(
      resolveApprovalThreadTitle("t1", {
        messages: [messageOf({ id: "t1", text: "Plan\u202e txt" })],
      }),
    ).toBe("Plan\\u{202e} txt");
  });

  it("localizes a recognizable failure preview while keeping ordinary titles", () => {
    setLocale("zh-CN");
    try {
      expect(
        resolveApprovalThreadTitle("t1", {
          summaries: [
            summary("t1", "I could not answer: the Provider cut the reply at its output limit"),
          ],
        }),
      ).toBe(t("chat.failure.truncated"));
      expect(
        resolveApprovalThreadTitle("t1", {
          messages: [messageOf({ id: "t1", text: "Root preview" })],
        }),
      ).toBe("Root preview");
    } finally {
      setLocale("en-US");
    }
  });

  it("falls back to a null title for an archived Thread with no loaded preview or attachment-only root", () => {
    expect(
      resolveApprovalThreadTitle("t-archived", { tasks: [], summaries: [], messages: [] }),
    ).toBeNull();
    expect(
      resolveApprovalThreadTitle("t-file", {
        summaries: [summary("t-file", "   ")],
        messages: [messageOf({ id: "t-file", text: "" })],
      }),
    ).toBeNull();
  });

  it("returns the Thread with a fallback title from the source resolver", () => {
    expect(
      resolveApprovalThreadSource(approval({ thread: "t-archived" }), {
        group: group(),
        tasks: [],
        summaries: [],
        messages: [],
      }),
    ).toEqual({ thread: "t-archived", title: null });
    expect(
      resolveApprovalThreadSource(approval({ thread: "t1" }), {
        group: group(),
        tasks: [task("t1", "Ship launch")],
      }),
    ).toEqual({ thread: "t1", title: "Ship launch" });
    expect(resolveApprovalThreadSource(approval(), { group: group() })).toBeNull();
  });
});
