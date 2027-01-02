import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { Message, ThreadSummary, UnreadThreadSummary } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { GroupThreadRootBar } from "./GroupThreadRootBar";

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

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

describe("GroupThreadRootBar failure previews", () => {
  it("localizes a failure preview in the row label and waiting prompt without touching normal text", () => {
    flush(() => setLocale("zh-CN"));
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    const failed = summary("failed");
    failed.thread.preview = raw;
    const failedView = renderBar({ phone: false, thread: failed });
    const failedLabel = failedView.getByRole("button").getAttribute("aria-label") ?? "";
    expect(failedLabel).toContain(t("chat.failure.truncated"));
    expect(failedLabel).not.toContain("Provider cut");
    failedView.unmount();

    const normal = summary("idle");
    normal.thread.preview = "Normal root text";
    const normalView = renderBar({ phone: false, thread: normal });
    expect(normalView.getByRole("button").getAttribute("aria-label")).toContain("Normal root text");
    normalView.unmount();

    const waiting = summary("waiting");
    waiting.thread.latest = {
      author: { kind: "bot", id: "b1" },
      preview: "The Model returned an empty reply.",
      at: "2026-01-01T09:05:00.000Z",
      seq: "r1",
    };
    const waitingView = renderBar({
      phone: true,
      thread: waiting,
      waiting: { prompt: "", bot: "b1", kind: "approval" },
    });
    const waitingButton = waitingView.getByRole("button");
    expect(waitingButton.textContent).toContain(t("chat.failure.empty_reply"));
    expect(waitingButton.textContent).not.toContain("The Model returned an empty reply.");
  });
});

describe("GroupThreadRootBar quiet running state", () => {
  it("names a zero-reply running topic View Thread once on both layouts", () => {
    for (const phone of [true, false]) {
      const view = renderBar({
        phone,
        thread: summary("working", 0),
        liveCoding: { running: 2, bot: "b1" },
      });
      const button = view.getByRole("button");
      expect(button.getAttribute("data-thread-state")).toBe("running");
      expect(button.textContent).toContain("View Thread");
      expect(button.textContent).not.toContain("Working");
      expect(button.textContent).not.toContain("×");
      expect(button.getAttribute("aria-label")).toContain("View Thread");
      expect(button.getAttribute("aria-label")?.match(/View Thread/g)).toHaveLength(1);
      expect(button.getAttribute("aria-label")).not.toContain("Working");
      expect(button.querySelector('use[href$="i-coding"]')).toBeNull();
      expect(
        [...button.querySelectorAll("span")].some((span) =>
          span.classList.contains("thread-pulse"),
        ),
      ).toBe(false);
      view.unmount();
    }
  });

  it("uses the reply count for a running topic with replies and no live coding mark", () => {
    const view = renderBar({
      phone: false,
      thread: summary("working", 2),
      liveCoding: { running: 2, bot: "b1" },
    });
    const button = view.getByRole("button");
    expect(button.textContent).toContain("2 replies");
    expect(button.textContent).not.toContain("Working");
    expect(button.textContent).not.toContain("×");
    expect(button.getAttribute("aria-label")).toContain("2 replies");
    expect(button.getAttribute("aria-label")?.match(/2 replies/g)).toHaveLength(1);
    expect(button.getAttribute("aria-label")).not.toContain("Working");
    expect(button.getAttribute("aria-label")).not.toContain("running");
    expect(button.querySelector('use[href$="i-coding"]')).toBeNull();
  });

  it("keeps the waiting and failed marks while dropping the live mark", () => {
    const waiting = renderBar({
      phone: true,
      thread: summary("waiting", 0),
      waiting: { prompt: "Needs you", bot: "b1", kind: "approval" },
      liveCoding: { running: 1, bot: "b1" },
    });
    expect(waiting.getByRole("button").textContent).toContain("Needs you");
    expect(waiting.getByRole("button").textContent).not.toContain("×");
    waiting.unmount();

    const failed = renderBar({
      phone: false,
      thread: summary("failed", 0),
    });
    const failedButton = failed.getByRole("button");
    expect(failedButton.textContent).toContain("Failed");
    expect(failedButton.textContent).not.toContain("Draft");
    expect(failedButton.getAttribute("aria-label")?.match(/Failed/g)).toHaveLength(1);
    expect(failedButton.textContent).not.toContain("×");
  });

  it("localizes View Thread in Chinese", () => {
    flush(() => setLocale("zh-CN"));
    const view = renderBar({ phone: false, thread: summary("working", 0) });
    expect(view.getByRole("button").textContent).toContain("查看话题");
    expect(view.getByRole("button").getAttribute("aria-label")).toContain("查看话题");
    expect(view.getByRole("button").textContent).not.toContain("正在处理");
  });
});
