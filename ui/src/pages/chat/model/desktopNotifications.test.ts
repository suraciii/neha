import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, RecordEvent, RunStatus } from "@/shared/api";
import { createDesktopNotifications } from "./desktopNotifications";

function installDesktopNotify(notify: (payload: unknown) => void): void {
  Object.defineProperty(window, "nehaDesktop", {
    configurable: true,
    value: {
      openSpaces: () => {},
      getSpaceLabel: async () => "",
      onSpaceAttention: () => () => {},
      hostedRoot: async () => null,
      openYourSpaces: async () => ({ ok: false }),
      notify,
    },
  });
}

function createNotifier() {
  const bots: Bot[] = [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot];
  return createDesktopNotifications({
    accountId: () => "u1",
    bots: () => bots,
    chatOf: () => "h1",
    botOf: () => "b1",
    isSubagent: () => false,
    muted: () => false,
  });
}

function messageAdded(options: {
  message: string;
  run: string | null;
  card?: { kind: string; [key: string]: unknown } | null;
}): RecordEvent {
  return {
    seq: "1",
    kind: "neha.message.added",
    version: 1,
    at: "2026-01-02T10:00:00.000Z",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    data: {
      message: options.message,
      chat: "h1",
      text: "",
      run: options.run,
      runs: [],
      mentions: [],
      all_bots: false,
      card: options.card ?? null,
    },
  } as unknown as RecordEvent;
}

function runFinished(options: {
  run: string;
  status?: RunStatus;
  reply?: string | null;
}): RecordEvent {
  return {
    seq: "2",
    kind: "neha.run.finished",
    version: 1,
    at: "2026-01-02T10:00:01.000Z",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    data: {
      run: options.run,
      status: options.status ?? "succeeded",
      reply: options.reply ?? null,
      usage: null,
      error: null,
    },
  } as unknown as RecordEvent;
}

function runWaiting(options: {
  run: string;
  request?: string | null;
  reason?: "control_request" | "control";
  answer?: "take_control" | "not_now" | null;
  acting?: string;
}): RecordEvent {
  return {
    seq: "3",
    kind: "neha.run.waiting",
    version: 1,
    at: "2026-01-02T10:00:02.000Z",
    author: { kind: "bot", id: "b1" },
    acting: options.acting ?? "u1",
    data: {
      run: options.run,
      computer: "c1",
      reason: options.reason ?? "control_request",
      text: "Take the screen",
      answer: options.answer ?? null,
      request: options.request ?? null,
    },
  } as unknown as RecordEvent;
}

afterEach(() => {
  vi.restoreAllMocks();
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("desktop notifications", () => {
  it("stays silent on a NO_REPLY finish with no view card", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    const desktop = createNotifier();

    desktop.notify(runFinished({ run: "r1", status: "succeeded", reply: null }));

    expect(notify).not.toHaveBeenCalled();
  });

  it("notifies with the view card message when a run finishes via present_card only", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    const hasFocus = vi.spyOn(document, "hasFocus");
    // Even if the window was focused when the card arrived and blurred before
    // the run finished, the finished notice still opens that card message.
    hasFocus.mockReturnValue(true);
    const desktop = createNotifier();

    desktop.notify(
      messageAdded({
        message: "m-card",
        run: "r1",
        card: { kind: "view", input: { title: "Build status" } },
      }),
    );
    hasFocus.mockReturnValue(false);
    desktop.notify(runFinished({ run: "r1", status: "succeeded", reply: null }));

    expect(notify).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenCalledWith({
      title: "Scout",
      body: "Scout finished.",
      chat: "h1",
      message: "m-card",
    });
  });

  it("does not trigger a finished notice for non-view cards when reply is null", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    const desktop = createNotifier();

    desktop.notify(
      messageAdded({
        message: "m-q",
        run: "r1",
        card: { kind: "question", question: "q1" },
      }),
    );
    desktop.notify(runFinished({ run: "r1", status: "succeeded", reply: null }));

    desktop.notify(
      messageAdded({
        message: "m-app",
        run: "r2",
        card: { kind: "app", file: "f1" },
      }),
    );
    desktop.notify(runFinished({ run: "r2", status: "succeeded", reply: null }));

    expect(notify).not.toHaveBeenCalled();
  });

  it("prefers the text reply over a recorded view card and ignores cancelled runs", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    const desktop = createNotifier();

    desktop.notify(
      messageAdded({
        message: "m-card-1",
        run: "r1",
        card: { kind: "view", input: { title: "Summary" } },
      }),
    );
    desktop.notify(runFinished({ run: "r1", status: "succeeded", reply: "m-reply-1" }));

    desktop.notify(
      messageAdded({
        message: "m-card-2",
        run: "r2",
        card: { kind: "view", input: { title: "Cancelled" } },
      }),
    );
    desktop.notify(runFinished({ run: "r2", status: "cancelled", reply: null }));

    expect(notify).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenCalledWith({
      title: "Scout",
      body: "Scout finished.",
      chat: "h1",
      message: "m-reply-1",
    });
  });

  it("bounds remembered view cards to 128 unfinished runs", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    const desktop = createNotifier();

    for (let i = 0; i < 129; i += 1) {
      desktop.notify(
        messageAdded({
          message: `m-card-${i}`,
          run: `r-${i}`,
          card: { kind: "view", input: { title: `Card ${i}` } },
        }),
      );
    }

    // The oldest entry (r-0) was evicted; the newest (r-128) is still retained.
    desktop.notify(runFinished({ run: "r-0", status: "succeeded", reply: null }));
    expect(notify).not.toHaveBeenCalled();

    desktop.notify(runFinished({ run: "r-128", status: "succeeded", reply: null }));
    expect(notify).toHaveBeenCalledWith({
      title: "Scout",
      body: "Scout finished.",
      chat: "h1",
      message: "m-card-128",
    });
  });

  it("notifies once for an unanswered takeover request and ignores control or answered waits", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    const desktop = createNotifier();

    desktop.notify(runWaiting({ run: "r1", request: "q1" }));
    desktop.notify(runWaiting({ run: "r1", request: "q1" }));
    desktop.notify(runWaiting({ run: "r2", request: "q2", reason: "control" }));
    desktop.notify(runWaiting({ run: "r3", request: "q3", answer: "not_now" }));
    desktop.notify(runWaiting({ run: "r4", request: "q4", acting: "u2" }));

    expect(notify).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenCalledWith({
      title: "Scout",
      body: "Scout is waiting for you.",
      chat: "h1",
      message: null,
    });
  });

  it("notifies on Group @mention with thread deep link and suppresses only when viewing that Thread", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
    let openThread: string | null = null;
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [],
      groups: () => [
        {
          id: "g1",
          name: "Launch",
          owner: "u1",
          created: "2026-01-01T00:00:00Z",
          members: [],
          status: "idle",
          active_runs: [],
        },
      ],
      users: () => [{ id: "u2", display_name: "Grace", role: "member", authenticator: false }],
      activeConversation: () => "g1",
      activeThread: () => openThread,
      chatOf: () => "g1",
      botOf: () => "b1",
      threadOf: () => "t1",
      isSubagent: () => false,
      muted: () => false,
    });

    // Viewing Group main stream (openThread === null) does NOT suppress Thread t1 @mention!
    desktop.notify({
      seq: "10",
      at: "2026-01-01T00:00:00Z",
      kind: "neha.message.added",
      author: { kind: "user", id: "u2" },
      acting: "u2",
      data: {
        chat: "g1",
        message: "m1",
        text: "@u1 check this",
        mentions: ["u1"],
        thread_id: "t1",
      },
    } as unknown as RecordEvent);
    expect(notify).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenCalledWith({
      title: "Launch",
      body: "Grace mentioned you in Launch.",
      chat: "g1",
      thread: "t1",
      message: "m1",
    });

    // Opening Thread t1 suppresses another @mention inside Thread t1.
    openThread = "t1";
    desktop.notify({
      seq: "11",
      at: "2026-01-01T00:01:00Z",
      kind: "neha.message.added",
      author: { kind: "user", id: "u2" },
      acting: "u2",
      data: {
        chat: "g1",
        message: "m2",
        text: "@u1 second ping",
        mentions: ["u1"],
        thread_id: "t1",
      },
    } as unknown as RecordEvent);
    expect(notify).toHaveBeenCalledOnce();

    // Viewing Group main stream (openThread === null) suppresses a main-stream
    // root @mention even when thread_id === message or the Run is a root Run.
    openThread = null;
    desktop.notify({
      seq: "11b",
      at: "2026-01-01T00:01:30Z",
      kind: "neha.message.added",
      author: { kind: "user", id: "u2" },
      acting: "u2",
      data: {
        chat: "g1",
        message: "m-root",
        text: "@u1 main root ping",
        mentions: ["u1"],
        thread_id: "m-root",
      },
    } as unknown as RecordEvent);
    expect(notify).toHaveBeenCalledOnce();
  });

  it("notifies on owned Task completion/failure and stopped Automations", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [
        {
          id: "b1",
          name: "Scout",
          owner: "u1",
          created: "2026-01-01T00:00:00Z",
        } as unknown as import("@/shared/api").Bot,
      ],
      chatOf: (run) => (run === "r1" ? "bd1" : undefined),
      botOf: (run) => (run === "r1" ? "b1" : undefined),
      threadOf: (run) => (run === "r1" ? "tk1" : undefined),
      isSubagent: () => false,
      muted: () => false,
    });

    // Real wire shape of neha.task.state_changed carries task/state/run/bot (no group/thread).
    desktop.notify({
      seq: "12",
      at: "2026-01-01T00:02:00Z",
      kind: "neha.task.state_changed",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        task: "k1",
        state: "completed",
        run: "r1",
        bot: "b1",
      },
    } as unknown as RecordEvent);

    desktop.notify({
      seq: "13",
      at: "2026-01-01T00:03:00Z",
      kind: "neha.automation.stopped",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        work: "w1",
        creator: "u1",
        conversation: "h1",
        bot: "b1",
      },
    } as unknown as RecordEvent);

    expect(notify).toHaveBeenCalledTimes(2);
    expect(notify).toHaveBeenNthCalledWith(1, {
      title: "Scout",
      body: "Scout finished.",
      chat: "bd1",
      thread: "tk1",
      message: null,
    });
    expect(notify).toHaveBeenNthCalledWith(2, {
      title: "Automation stopped",
      body: "An Automation you created stopped.",
      chat: "h1",
      message: null,
    });
  });
});
