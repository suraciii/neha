import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";
import type { Message, ThreadSummary, UnreadThreadSummary } from "@/shared/api";
import { GroupThreadRootBar } from "./GroupThreadRootBar";

afterEach(cleanup);

const message = {
  id: "m1",
  chat: "g1",
  seq: "m1",
  at: "2026-01-01T09:00:00.000Z",
  author: { kind: "user", id: "u1" },
  text: "Root",
} as unknown as Message;

function summary(status: ThreadSummary["status"], replyCount = 2): ThreadSummary {
  return {
    thread: {
      id: "m1",
      chat: "g1",
      author: { kind: "user", id: "u1" },
      preview: "Root",
      created: "2026-01-01T09:00:00.000Z",
      created_seq: "m1",
      reply_count: replyCount,
      latest: {
        author: { kind: "bot", id: "b1" },
        preview: "Latest",
        at: "2026-01-01T09:05:00.000Z",
        seq: "r1",
      },
      participants: [],
      last_activity: "2026-01-01T09:05:00.000Z",
      last_activity_seq: "r1",
    },
    status,
  } as unknown as ThreadSummary;
}

const unread = { thread: "m1" } as UnreadThreadSummary;

function renderBar(options: {
  phone: boolean;
  thread: ThreadSummary;
  unread?: UnreadThreadSummary;
  waiting?: { prompt: string; bot: string | null; kind: "approval" };
  liveCoding?: { running: number; bot: string | null } | null;
  connectionUncertain?: boolean;
}) {
  return render(() => (
    <GroupThreadRootBar
      message={message}
      summary={options.thread}
      unread={options.unread}
      draft={false}
      waiting={options.waiting}
      liveCoding={options.liveCoding ?? null}
      waitingThreadIds={undefined}
      rootTask={undefined}
      phone={options.phone}
      connectionUncertain={options.connectionUncertain}
      groupAvatar={() => ({ kind: "user", name: "Ada" })}
      replyLabel={(count) => `${count} replies`}
      onOpen={() => {}}
    />
  ));
}

function replyClasses(view: ReturnType<typeof render>): string[] {
  const button = view.getByRole("button");
  const reply = button.firstElementChild;
  if (!reply) throw new Error("no thread root reply row");
  return [...reply.children].map((child) => child.className);
}

// The phone and desktop rows share one component, but the state marks keep the
// DOM order the original two rows had: CSS does not reorder them.
describe("GroupThreadRootBar state mark order", () => {
  it("keeps the phone order: avatar, unread dot, failed dot, failed word", () => {
    const view = renderBar({
      phone: true,
      thread: summary("failed"),
      unread,
    });
    expect(replyClasses(view)).toEqual([
      "group-thread-root__avatar",
      "group-thread-root__dot",
      "group-thread-root__dot group-thread-root__dot--failed",
      "group-thread-root__failed",
      "group-thread-root__count",
      "group-thread-root__time",
    ]);
  });

  it("keeps the desktop failed order: failed dot before the avatar, no unread dot", () => {
    const view = renderBar({
      phone: false,
      thread: summary("failed"),
      unread,
    });
    expect(replyClasses(view)).toEqual([
      "group-thread-root__dot group-thread-root__dot--failed",
      "group-thread-root__avatar",
      "group-thread-root__failed",
      "group-thread-root__count",
      "group-thread-root__time",
    ]);
  });

  it("keeps the desktop unread order: unread dot before the avatar", () => {
    const view = renderBar({
      phone: false,
      thread: summary("idle"),
      unread,
    });
    expect(replyClasses(view)).toEqual([
      "group-thread-root__dot group-thread-root__dot--unread",
      "group-thread-root__avatar",
      "group-thread-root__count",
      "group-thread-root__time",
    ]);
  });

  it("keeps the phone unread order: unread dot after the avatar", () => {
    const view = renderBar({
      phone: true,
      thread: summary("idle"),
      unread,
    });
    expect(replyClasses(view)).toEqual([
      "group-thread-root__avatar",
      "group-thread-root__dot",
      "group-thread-root__count",
      "group-thread-root__time",
    ]);
  });

  it("keeps the waiting order on both layouts", () => {
    const waiting = { prompt: "Needs you", bot: "b1", kind: "approval" as const };
    const desktop = renderBar({ phone: false, thread: summary("waiting"), waiting });
    expect(replyClasses(desktop)).toEqual([
      "group-thread-root__dot group-thread-root__dot--waiting",
      "group-thread-root__avatar",
      "group-thread-root__prompt",
    ]);
    desktop.unmount();
    const phone = renderBar({ phone: true, thread: summary("waiting"), waiting });
    expect(replyClasses(phone)).toEqual(["group-thread-root__avatar", "group-thread-root__prompt"]);
  });

  it("suppresses stale working, waiting, and coding marks when connectionUncertain", () => {
    const view = renderBar({
      phone: false,
      thread: summary("working", 2),
      liveCoding: { running: 2, bot: "b1" },
      connectionUncertain: true,
    });
    const button = view.getByRole("button");
    expect(button.getAttribute("data-thread-state")).toBe("settled");
    expect(button.getAttribute("aria-label") ?? "").not.toContain("Working");
    expect(button.getAttribute("aria-label") ?? "").not.toContain("coding");
    expect(view.container.textContent).toContain("2 replies");
    expect(view.container.textContent).not.toContain("Working");
    expect(view.container.textContent).not.toContain("×2");
    view.unmount();

    // A zero-reply thread whose only signal was stale live work hides the row offline.
    const zeroReply = renderBar({
      phone: false,
      thread: summary("working", 0),
      waiting: { prompt: "Needs you", bot: "b1", kind: "approval" },
      connectionUncertain: true,
    });
    expect(zeroReply.queryByRole("button")).toBeNull();
  });
});
