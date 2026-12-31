import { describe, expect, it } from "vitest";
import type { ThreadSummary } from "@/shared/api";
import {
  compareThreadsByLastMessage,
  threadBackgroundTone,
  threadHasLiveWork,
  threadLastMessage,
  threadTimeValue,
} from "./threadWork";

function summary(
  id: string,
  options: {
    created?: string;
    latest?: string | null;
    status?: ThreadSummary["status"];
    background?: ThreadSummary["background"];
  } = {},
): ThreadSummary {
  const created = options.created ?? "2026-12-31T10:00:00.000Z";
  return {
    thread: {
      id,
      chat: "g1",
      author: { kind: "user", id: "u1" },
      preview: `root ${id}`,
      created,
      created_seq: "1",
      reply_count: options.latest === null ? 0 : 1,
      ...(options.latest === null
        ? {}
        : {
            latest: {
              author: { kind: "bot", id: "b1" },
              preview: `latest ${id}`,
              at: options.latest ?? "2026-12-31T10:01:00.000Z",
              seq: "2",
            },
          }),
      participants: [{ kind: "user", id: "u1" }],
      last_activity: "2026-12-31T23:59:59.000Z",
      last_activity_seq: "9",
    },
    status: options.status ?? "idle",
    ...(options.background === undefined ? {} : { background: options.background }),
  };
}

describe("Thread reading order", () => {
  it("reads the last Message from the latest reply or the root when there is none", () => {
    const replied = summary("a", { latest: "2026-12-31T10:05:30.250Z" });
    expect(threadLastMessage(replied)).toEqual({
      at: "2026-12-31T10:05:30.250Z",
      author: { kind: "bot", id: "b1" },
      preview: "latest a",
    });
    expect(threadTimeValue(replied)).toBe("2026-12-31T10:05:30.250Z");

    const rootOnly = summary("b", { created: "2026-12-31T10:04:00.000Z", latest: null });
    expect(threadLastMessage(rootOnly)).toEqual({
      at: "2026-12-31T10:04:00.000Z",
      author: { kind: "user", id: "u1" },
      preview: "root b",
    });
    expect(threadTimeValue(rootOnly)).toBe("2026-12-31T10:04:00.000Z");
  });

  it("orders by the full instant, including seconds, not by last_activity or display text", () => {
    const threads = [
      summary("oldest", { latest: "2026-12-31T10:00:00.000Z" }),
      summary("late", { latest: "2026-12-31T10:15:59.000Z" }),
      summary("early", { latest: "2026-12-31T10:15:45.000Z" }),
      summary("root", { created: "2026-12-31T10:10:00.000Z", latest: null }),
    ];
    // last_activity is identical for every fixture and must not decide order.
    expect([...threads].sort(compareThreadsByLastMessage).map((t) => t.thread.id)).toEqual([
      "late",
      "early",
      "root",
      "oldest",
    ]);
  });

  it("uses a stable Thread id tie-break for equal instants", () => {
    const at = "2026-12-31T10:15:00.000Z";
    const threads = [
      summary("b", { latest: at }),
      summary("a", { latest: at }),
      summary("c", { latest: at }),
    ];
    expect([...threads].sort(compareThreadsByLastMessage).map((t) => t.thread.id)).toEqual([
      "a",
      "b",
      "c",
    ]);
    // Reversing the input gives the same order.
    expect(
      [...threads]
        .reverse()
        .sort(compareThreadsByLastMessage)
        .map((t) => t.thread.id),
    ).toEqual(["a", "b", "c"]);
  });

  it("keeps a deterministic order when a timestamp cannot be parsed", () => {
    const threads = [
      summary("valid", { latest: "2026-12-31T10:15:00.000Z" }),
      summary("broken", { latest: "not-a-date" }),
    ];
    const first = [...threads].sort(compareThreadsByLastMessage).map((t) => t.thread.id);
    const second = [...threads]
      .reverse()
      .sort(compareThreadsByLastMessage)
      .map((t) => t.thread.id);
    expect(first).toEqual(second);
    expect(first).toHaveLength(2);
  });
});

describe("Thread live work", () => {
  it("counts only running work, never queued or waiting work", () => {
    expect(threadHasLiveWork(summary("working", { status: "working" }))).toBe(true);
    expect(
      threadHasLiveWork(
        summary("bg-running", {
          background: [{ subagent: "s1", title: "Research", status: "running", run: "r1" }],
        }),
      ),
    ).toBe(true);
    expect(
      threadHasLiveWork(
        summary("bg-queued", {
          background: [{ subagent: "s1", title: "Research", status: "queued", run: "r1" }],
        }),
      ),
    ).toBe(false);
    expect(
      threadHasLiveWork(
        summary("bg-waiting", {
          background: [{ subagent: "s1", title: "Research", status: "waiting", run: "r1" }],
        }),
      ),
    ).toBe(false);
    expect(threadHasLiveWork(summary("coding"), 2)).toBe(true);
    expect(threadHasLiveWork(summary("idle"))).toBe(false);
  });

  it("reads the background tone with running over waiting over queued", () => {
    expect(
      threadBackgroundTone(
        summary("queued", {
          background: [{ subagent: "s1", title: "One", status: "queued", run: "r1" }],
        }),
      ),
    ).toBe("queued");
    expect(
      threadBackgroundTone(
        summary("waiting", {
          background: [
            { subagent: "s1", title: "One", status: "waiting", run: "r1" },
            { subagent: "s2", title: "Two", status: "queued", run: "r2" },
          ],
        }),
      ),
    ).toBe("waiting");
    expect(
      threadBackgroundTone(
        summary("running", {
          background: [
            { subagent: "s1", title: "One", status: "waiting", run: "r1" },
            { subagent: "s2", title: "Two", status: "running", run: "r2" },
          ],
        }),
      ),
    ).toBe("running");
    expect(
      threadBackgroundTone(
        summary("deduped", {
          background: [
            { subagent: "s1", title: "One", status: "running", run: "r1" },
            { subagent: "s1", title: "One", status: "succeeded", run: "r2" },
          ],
        }),
      ),
    ).toBe("running");
    expect(threadBackgroundTone(summary("idle"))).toBeNull();
  });
});
