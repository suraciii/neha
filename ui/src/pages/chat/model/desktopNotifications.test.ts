import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, Group, RecordEvent, RunStatus, User } from "@/shared/api";
import { createDesktopNotifications, type DesktopNotificationsDeps } from "./desktopNotifications";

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

function setWindowFocus(focused: boolean): void {
  vi.spyOn(document, "hasFocus").mockReturnValue(focused);
  Object.defineProperty(document, "visibilityState", {
    value: "visible",
    configurable: true,
  });
}

function createNotifier(overrides: Partial<DesktopNotificationsDeps> = {}) {
  const bots: Bot[] = [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot];
  return createDesktopNotifications({
    accountId: () => "u1",
    bots: () => bots,
    chatOf: () => "h1",
    botOf: () => "b1",
    isSubagent: () => false,
    muted: () => false,
    ...overrides,
  });
}

function group(overrides: Partial<Group> = {}): Group {
  return {
    id: "g1",
    name: "Launch",
    owner: "u1",
    created: "2026-01-01T00:00:00Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
    ...overrides,
  } as unknown as Group;
}

function messageAdded(options: {
  message: string;
  run?: string | null;
  card?: { kind: string; [key: string]: unknown } | null;
  author?: { kind: "bot" | "user"; id: string };
  chat?: string;
  mentions?: string[];
  all_bots?: boolean;
  thread_id?: string;
  reply_to?: string;
}): RecordEvent {
  return {
    seq: "1",
    kind: "neha.message.added",
    version: 1,
    at: "2026-01-02T10:00:00.000Z",
    author: options.author ?? { kind: "bot", id: "b1" },
    acting: "u1",
    data: {
      message: options.message,
      chat: options.chat ?? "h1",
      text: "",
      run: options.run ?? null,
      runs: [],
      mentions: options.mentions ?? [],
      all_bots: options.all_bots ?? false,
      card: options.card ?? null,
      ...(options.thread_id !== undefined ? { thread_id: options.thread_id } : {}),
      ...(options.reply_to !== undefined ? { reply_to: options.reply_to } : {}),
    },
  } as unknown as RecordEvent;
}

function summonAdded(options: {
  summon: string;
  message?: string;
  chat?: string;
  thread?: string;
  bot?: string;
  run?: string;
  acting?: string;
  kind?: string;
  users?: string[];
  tasks?: string[];
}): RecordEvent {
  return {
    seq: "4",
    kind: "neha.summon.added",
    version: 1,
    at: "2026-01-02T10:00:03.000Z",
    author: { kind: "bot", id: options.bot ?? "b1" },
    acting: options.acting ?? "u1",
    data: {
      summon: options.summon,
      message: options.message ?? `m-${options.summon}`,
      chat: options.chat ?? "h1",
      bot: options.bot ?? "b1",
      run: options.run ?? `r-${options.summon}`,
      acting: options.acting ?? "u1",
      kind: options.kind,
      reason: "Needs input",
      users: options.users ?? [],
      tasks: options.tasks ?? [],
      ...(options.thread !== undefined ? { thread: options.thread } : {}),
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

function taskStateChanged(options: {
  task: string;
  state: string;
  author?: { kind: "bot" | "user"; id: string };
  acting?: string;
  bot?: string;
  group?: string;
  thread?: string;
  run?: string;
}): RecordEvent {
  return {
    seq: "5",
    kind: "neha.task.state_changed",
    version: 1,
    at: "2026-01-02T10:00:04.000Z",
    author: options.author ?? { kind: "bot", id: "b1" },
    acting: options.acting ?? "u1",
    data: {
      task: options.task,
      state: options.state,
      ...(options.bot !== undefined ? { bot: options.bot } : {}),
      ...(options.group !== undefined ? { group: options.group } : {}),
      ...(options.thread !== undefined ? { thread: options.thread } : {}),
      ...(options.run !== undefined ? { run: options.run } : {}),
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
    setWindowFocus(false);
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
      body: "Finished.",
      chat: "h1",
      message: "m-card",
    });
  });

  it("does not trigger a finished notice for non-view cards when reply is null", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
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
    setWindowFocus(false);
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
      body: "Finished.",
      chat: "h1",
      message: "m-reply-1",
    });
  });

  it("bounds remembered view cards to 128 unfinished runs", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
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
      body: "Finished.",
      chat: "h1",
      message: "m-card-128",
    });
  });

  it("notifies once for an unanswered takeover request and ignores control or answered waits", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const desktop = createNotifier();

    desktop.notify(runWaiting({ run: "r1", request: "q1" }));
    desktop.notify(runWaiting({ run: "r1", request: "q1" }));
    desktop.notify(runWaiting({ run: "r2", request: "q2", reason: "control" }));
    desktop.notify(runWaiting({ run: "r3", request: "q3", answer: "not_now" }));
    desktop.notify(runWaiting({ run: "r4", request: "q4", acting: "u2" }));

    expect(notify).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenCalledWith({
      title: "Scout",
      body: "Waiting for you to take control.",
      chat: "h1",
      message: null,
    });
  });

  it("notifies on Group @mention with thread deep link when unfocused and suppresses it while focused", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    const hasFocus = vi.spyOn(document, "hasFocus").mockReturnValue(false);
    Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [],
      groups: () => [group({ id: "g1", name: "Launch" })],
      users: () => [{ id: "u2", display_name: "Grace", role: "member", authenticator: false }],
      chatOf: () => "g1",
      botOf: () => "b1",
      threadOf: () => "t1",
      isSubagent: () => false,
      muted: () => false,
    });

    // Unfocused: a Thread mention opens that Thread.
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
    expect(notify).toHaveBeenNthCalledWith(1, {
      title: "Launch",
      body: "Grace mentioned you.",
      chat: "g1",
      thread: "t1",
      message: "m1",
    });

    // A root Message whose thread_id equals its own id has no Thread deep link.
    desktop.notify({
      seq: "11",
      at: "2026-01-01T00:01:00Z",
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
    expect(notify).toHaveBeenNthCalledWith(2, {
      title: "Launch",
      body: "Grace mentioned you.",
      chat: "g1",
      message: "m-root",
    });

    // Focused: even a mention in another conversation stays in the app.
    hasFocus.mockReturnValue(true);
    desktop.notify({
      seq: "12",
      at: "2026-01-01T00:02:00Z",
      kind: "neha.message.added",
      author: { kind: "user", id: "u2" },
      acting: "u2",
      data: {
        chat: "g1",
        message: "m-focused",
        text: "@u1 focused ping",
        mentions: ["u1"],
      },
    } as unknown as RecordEvent);
    expect(notify).toHaveBeenCalledTimes(2);
  });

  it("notifies on owned Task failure and stopped Automations, keeping completed Tasks silent", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [
        {
          id: "b1",
          name: "Scout",
          owner: "u1",
          created: "2026-01-01T00:00:00Z",
        } as unknown as Bot,
      ],
      boards: () => [{ board: "bd1", name: "Release" }],
      tasks: () => [{ task: "k1", group: "bd1", thread: "tk1", root_message: "tk1", owner: "u1" }],
      chatOf: (run) => (run === "r1" ? "bd1" : undefined),
      botOf: () => undefined,
      threadOf: (run) => (run === "r1" ? "tk1" : undefined),
      isSubagent: () => false,
      isTaskBoundRun: (run) => run === "r1",
      muted: () => false,
    });

    // Completed Tasks are T3a silent.
    desktop.notify({
      seq: "12",
      at: "2026-01-01T00:02:00Z",
      kind: "neha.task.state_changed",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        task: "k1",
        state: "completed",
        by: "b1",
      },
    } as unknown as RecordEvent);

    // The BoardTask's own neha.run.finished must not double-notify.
    desktop.notify(runFinished({ run: "r1", status: "succeeded", reply: "m-task-reply" }));

    // A newly created Task cached from live neha.task.created resolves even before tasks() reloads.
    desktop.notify({
      seq: "12b",
      at: "2026-01-01T00:02:30Z",
      kind: "neha.task.created",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: {
        task: "k2",
        group: "bd1",
        root_message: "tk2",
        owner: "u1",
      },
    } as unknown as RecordEvent);
    desktop.notify({
      seq: "12c",
      at: "2026-01-01T00:02:35Z",
      kind: "neha.task.state_changed",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        task: "k2",
        state: "failed",
        by: "b1",
      },
    } as unknown as RecordEvent);

    // User-authored terminal transitions must stay silent even if acting matches.
    desktop.notify({
      seq: "12d",
      at: "2026-01-01T00:02:40Z",
      kind: "neha.task.state_changed",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data: {
        task: "k2",
        state: "completed",
        by: "u1",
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
      title: "Scout · Release",
      body: "Could not finish.",
      chat: "bd1",
      thread: "tk2",
      message: null,
    });
    expect(notify).toHaveBeenNthCalledWith(2, {
      title: "Automation stopped",
      body: "An Automation you created stopped.",
      chat: "h1",
      message: null,
    });
  });

  it("resolves Bot identity from event.author and botOfChat, honors Bot Mute, and never renders Member", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const mutedBots = new Set<string>(["b-muted"]);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [],
      chats: () => [
        { id: "h1", bot: "b1", bot_name: "Scout" },
        { id: "h-muted", bot: "b-muted", bot_name: "Noisy" },
      ],
      groups: () => [
        {
          id: "g1",
          name: "Launch",
          owner: "u1",
          created: "2026-01-01T00:00:00Z",
          members: [],
          status: "idle",
          active_runs: [],
          deleted_bots: [{ bot: "b-del", name: "ArchiveBot" }],
        } as unknown as Group,
      ],
      boards: () => [{ board: "bd1", name: "Release" }],
      users: () => [],
      chatOf: (run) => {
        if (run === "r-muted") return "h-muted";
        if (run === "r-del" || run === "r-unknown-group") return "g1";
        if (run === "r-unknown-failed") return "h-unknown";
        return "h1";
      },
      botOf: () => undefined,
      botOfChat: (chat) => (chat === "h-muted" ? "b-muted" : chat === "h1" ? "b1" : null),
      isSubagent: () => false,
      muted: (scope) => scope.kind === "bot" && mutedBots.has(scope.bot),
    });

    // Missing botOf(run) must still apply the private Chat's Bot mute.
    desktop.notify({
      ...runFinished({ run: "r-muted", status: "succeeded", reply: "m-muted" }),
      author: { kind: "bot", id: "b-muted" },
    } as RecordEvent);
    expect(notify).not.toHaveBeenCalled();

    // Missing bots() entry falls back to chat.bot_name.
    desktop.notify(runFinished({ run: "r1", status: "succeeded", reply: "m1" }));
    // Deleted Group Bot falls back to raw deleted.name paired with the Group name.
    desktop.notify({
      ...runFinished({ run: "r-del", status: "failed", reply: null }),
      author: { kind: "bot", id: "b-del" },
    } as RecordEvent);
    // Unresolved Group Bot falls back to the Group name without "Member".
    desktop.notify({
      ...runFinished({ run: "r-unknown-group", status: "failed", reply: null }),
      author: { kind: "bot", id: "b-other" },
    } as RecordEvent);
    // Unresolved private Chat falls back cleanly to Neha + symmetric subjectless copy.
    desktop.notify({
      ...runFinished({ run: "r-unknown-private", status: "succeeded", reply: "m-up" }),
      author: { kind: "bot", id: "b-other" },
    } as RecordEvent);
    desktop.notify({
      ...runFinished({ run: "r-unknown-failed", status: "failed", reply: null }),
      author: { kind: "bot", id: "b-other" },
    } as RecordEvent);
    // Unknown mention author in a Board uses Board name + "Someone mentioned you.".
    desktop.notify({
      seq: "20",
      at: "2026-01-01T00:00:00Z",
      kind: "neha.message.added",
      author: { kind: "user", id: "u-unknown" },
      acting: "u-unknown",
      data: {
        chat: "bd1",
        message: "m-bd",
        text: "@u1 ping",
        mentions: ["u1"],
      },
    } as unknown as RecordEvent);

    expect(notify.mock.calls.map(([arg]) => ({ title: arg.title, body: arg.body }))).toEqual([
      { title: "Scout", body: "Finished." },
      { title: "ArchiveBot · Launch", body: "Could not finish." },
      { title: "Launch", body: "Could not finish." },
      { title: "Neha", body: "Work finished." },
      { title: "Neha", body: "Work could not finish." },
      { title: "Release", body: "Someone mentioned you." },
    ]);
    expect(JSON.stringify(notify.mock.calls)).not.toContain("Member");
  });

  it("distinguishes approval, question, credential, and control waits and handles unknown-Bot fallbacks", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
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
      chatOf: () => "g1",
      botOf: () => undefined,
      isSubagent: () => false,
      muted: () => false,
    });

    desktop.notify({
      seq: "30",
      at: "2026-01-01T00:00:00Z",
      kind: "neha.approval.requested",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: { approval: "a1", chat: "g1", acting: "u1", bot: "b1", run: "r1" },
    } as unknown as RecordEvent);
    desktop.notify({
      seq: "31",
      at: "2026-01-01T00:00:00Z",
      kind: "neha.question.requested",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: { question: "q1", chat: "h1", acting: "u1", bot: "b1", run: "r1" },
    } as unknown as RecordEvent);
    desktop.notify({
      seq: "32",
      at: "2026-01-01T00:00:00Z",
      kind: "neha.vault.requested",
      author: { kind: "bot", id: "b-other" },
      acting: "u1",
      data: { request: "v1", chat: "g1", acting: "u1", bot: "b-other", run: "r2" },
    } as unknown as RecordEvent);
    desktop.notify({
      ...runWaiting({ run: "r3", request: "c1" }),
      author: { kind: "bot", id: "b-other" },
    } as RecordEvent);

    expect(notify.mock.calls.map(([arg]) => ({ title: arg.title, body: arg.body }))).toEqual([
      { title: "Scout · Launch", body: "Needs your approval." },
      { title: "Scout", body: "Has a question for you." },
      { title: "Launch", body: "Credential requested." },
      { title: "Launch", body: "Screen control requested." },
    ]);
  });

  it("suppresses failed Subagent and quiet runs on neha.run.finished", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
      chatOf: () => "h1",
      botOf: () => "b1",
      isSubagent: (run) => run === "r-sub",
      isQuiet: (run) => run === "r-quiet",
      muted: () => false,
    });

    desktop.notify(runFinished({ run: "r-sub", status: "failed", reply: null }));
    desktop.notify(runFinished({ run: "r-quiet", status: "failed", reply: null }));
    expect(notify).not.toHaveBeenCalled();
  });

  it("suppresses soft summons, mentions, failures, and T2 results while focused, but shows cross-topic hard waits", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(true);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
      chats: () => [{ id: "h1", bot: "b1", bot_name: "Scout" }],
      groups: () => [group({ id: "g1", name: "Launch" })],
      activeConversation: () => "h-other",
      activeThread: () => null,
      chatOf: (run) => (run === "r-group" ? "g1" : "h1"),
      botOf: () => "b1",
      isSubagent: () => false,
      muted: () => false,
    });

    desktop.notify(summonAdded({ summon: "s1", run: "r-sum", kind: "decision" }));
    desktop.notify(
      messageAdded({
        message: "m-mention",
        chat: "g1",
        author: { kind: "user", id: "u2" },
        mentions: ["u1"],
      }),
    );
    desktop.notify(runFinished({ run: "r-fail", status: "failed", reply: null }));
    desktop.notify(runFinished({ run: "r-ok", status: "succeeded", reply: "m-ok" }));
    desktop.notify(
      messageAdded({
        message: "m-all",
        chat: "g1",
        author: { kind: "user", id: "u2" },
        all_bots: true,
      }),
    );
    desktop.notify(taskStateChanged({ task: "k1", state: "failed", group: "g1" }));
    desktop.notify({
      seq: "40",
      at: "2026-01-01T00:00:00Z",
      kind: "neha.automation.stopped",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: { work: "w1", creator: "u1", conversation: "h1", bot: "b1" },
    } as unknown as RecordEvent);
    expect(notify).not.toHaveBeenCalled();

    // The window is focused elsewhere, so this hard wait is not being viewed.
    desktop.notify({
      seq: "41",
      at: "2026-01-01T00:00:01Z",
      kind: "neha.approval.requested",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: { approval: "a1", chat: "h1", acting: "u1", bot: "b1", run: "r-wait" },
    } as unknown as RecordEvent);
    expect(notify).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenCalledWith({
      title: "Scout",
      body: "Needs your approval.",
      chat: "h1",
      message: null,
    });
  });

  it("shows focused hard waits for other conversations and suppresses the one being viewed", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(true);
    let activeConversation: string | null = "g2";
    let activeThread: string | null = null;
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
      groups: () => [group({ id: "g1", name: "Launch" })],
      activeConversation: () => activeConversation,
      activeThread: () => activeThread,
      chatOf: () => "g1",
      botOf: () => "b1",
      threadOf: (run) => (run === "r-t1" ? "t1" : undefined),
      isSubagent: () => false,
      muted: () => false,
    });

    // Viewing another conversation: the hard wait still shows.
    desktop.notify({
      seq: "50",
      at: "2026-01-01T00:00:00Z",
      kind: "neha.approval.requested",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: { approval: "a1", chat: "g1", acting: "u1", bot: "b1", run: "r-t1" },
    } as unknown as RecordEvent);
    expect(notify).toHaveBeenNthCalledWith(1, {
      title: "Scout · Launch",
      body: "Needs your approval.",
      chat: "g1",
      thread: "t1",
      message: null,
    });

    // Viewing the same conversation but a different Thread: still shows.
    activeConversation = "g1";
    activeThread = "t2";
    desktop.notify({
      seq: "51",
      at: "2026-01-01T00:00:01Z",
      kind: "neha.question.requested",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: { question: "q1", chat: "g1", acting: "u1", bot: "b1", run: "r-t1" },
    } as unknown as RecordEvent);
    expect(notify).toHaveBeenNthCalledWith(2, {
      title: "Scout · Launch",
      body: "Has a question for you.",
      chat: "g1",
      thread: "t1",
      message: null,
    });

    // Viewing the exact Thread suppresses credential and control waits.
    activeThread = "t1";
    desktop.notify({
      seq: "52",
      at: "2026-01-01T00:00:02Z",
      kind: "neha.vault.requested",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: { request: "v1", chat: "g1", acting: "u1", bot: "b1", run: "r-t1" },
    } as unknown as RecordEvent);
    desktop.notify(runWaiting({ run: "r-t1", request: "c1" }));
    expect(notify).toHaveBeenCalledTimes(2);

    // Viewing the conversation's main stream suppresses a threadless wait.
    activeThread = null;
    desktop.notify(runWaiting({ run: "r-no-thread", request: "c2" }));
    expect(notify).toHaveBeenCalledTimes(2);

    // Viewing another conversation again shows a threadless wait.
    activeConversation = "g2";
    desktop.notify(runWaiting({ run: "r-no-thread-2", request: "c3" }));
    expect(notify).toHaveBeenNthCalledWith(3, {
      title: "Scout · Launch",
      body: "Waiting for you to take control.",
      chat: "g1",
      message: null,
    });
  });

  it("notifies SummonAdded with kind copy, target filtering, mute, dedupe, and deep link when unfocused", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    let muted = false;
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
      groups: () => [group({ id: "g1", name: "Launch" })],
      tasks: () => [
        { task: "k-other", group: "g1", thread: "t1", root_message: "t1", owner: "u2" },
        { task: "k-mine", group: "g1", thread: "t1", root_message: "t1", owner: "u1" },
      ],
      chatOf: () => "g1",
      botOf: () => "b1",
      isSubagent: () => false,
      muted: () => muted,
    });

    desktop.notify(
      summonAdded({
        summon: "s-decision",
        kind: "decision",
        chat: "g1",
        thread: "t1",
        message: "m-d",
        run: "r-d",
      }),
    );
    desktop.notify(
      summonAdded({
        summon: "s-advice",
        kind: "advice",
        chat: "h1",
        message: "m-a",
        run: "r-a",
      }),
    );
    desktop.notify(summonAdded({ summon: "s-material", kind: "material", chat: "g1", run: "r-m" }));
    desktop.notify(summonAdded({ summon: "s-review", kind: "review", chat: "g1", run: "r-v" }));
    desktop.notify(summonAdded({ summon: "s-fallback", chat: "g1", run: "r-f" }));
    // Duplicate summon ids are delivered once.
    desktop.notify(
      summonAdded({
        summon: "s-decision",
        kind: "decision",
        chat: "g1",
        thread: "t1",
        message: "m-d",
        run: "r-d",
      }),
    );
    // Explicit target users must include the account.
    desktop.notify(
      summonAdded({ summon: "s-other-user", users: ["u2"], acting: "u2", chat: "g1" }),
    );
    desktop.notify(
      summonAdded({ summon: "s-both-users", users: ["u1", "u2"], acting: "u2", chat: "g1" }),
    );
    // Blocked Tasks target their owners, and the acting User always remains a target.
    desktop.notify(
      summonAdded({ summon: "s-other-task", tasks: ["k-other"], acting: "u2", chat: "g1" }),
    );
    desktop.notify(
      summonAdded({ summon: "s-my-task", tasks: ["k-mine"], acting: "u2", chat: "g1" }),
    );
    desktop.notify(
      summonAdded({ summon: "s-unknown-task", tasks: ["k-unknown"], acting: "u2", chat: "g1" }),
    );
    desktop.notify(summonAdded({ summon: "s-other-acting", acting: "u2", chat: "g1" }));
    desktop.notify(summonAdded({ summon: "s-acting-task", tasks: ["k-unknown"], chat: "g1" }));
    // Muted scope suppresses the notice.
    muted = true;
    desktop.notify(summonAdded({ summon: "s-muted", chat: "g1", run: "r-muted" }));
    muted = false;

    expect(notify).toHaveBeenCalledTimes(8);
    expect(notify).toHaveBeenNthCalledWith(1, {
      title: "Scout · Launch",
      body: "Needs your decision.",
      chat: "g1",
      thread: "t1",
      message: "m-d",
    });
    expect(notify).toHaveBeenNthCalledWith(2, {
      title: "Scout",
      body: "Wants your input.",
      chat: "h1",
      message: "m-a",
    });
    expect(notify.mock.calls.map(([arg]) => ({ title: arg.title, body: arg.body }))).toEqual([
      { title: "Scout · Launch", body: "Needs your decision." },
      { title: "Scout", body: "Wants your input." },
      { title: "Scout · Launch", body: "Needs information from you." },
      { title: "Scout · Launch", body: "Ready for your review." },
      { title: "Scout · Launch", body: "Waiting for your reply." },
      { title: "Scout · Launch", body: "Waiting for your reply." },
      { title: "Scout · Launch", body: "Waiting for your reply." },
      { title: "Scout · Launch", body: "Waiting for your reply." },
    ]);
  });

  it("never notifies Bot-authored mentions and separates human @you T1 from @all announcements", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [],
      groups: () => [
        group({
          id: "g1",
          name: "Launch",
          owner: "u1",
          members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "user", id: "u2" } }],
        } as Partial<Group>),
        group({
          id: "g-outside",
          name: "Elsewhere",
          owner: "u3",
          members: [{ member: { kind: "user", id: "u3" } }],
        } as Partial<Group>),
      ],
      users: () => [
        {
          id: "u2",
          display_name: "Grace",
          role: "member",
          authenticator: false,
        } as unknown as User,
      ],
      chatOf: () => "g1",
      botOf: () => undefined,
      isSubagent: () => false,
      muted: () => false,
    });

    // Bot-authored mentions fail closed, though the view card is still tracked.
    desktop.notify(
      messageAdded({
        message: "m-bot",
        run: "r-bot",
        chat: "g1",
        mentions: ["u1"],
        card: { kind: "view", input: { title: "Status" } },
      }),
    );
    expect(notify).not.toHaveBeenCalled();

    desktop.notify(
      messageAdded({
        message: "m-mention",
        chat: "g1",
        author: { kind: "user", id: "u2" },
        mentions: ["u1"],
        thread_id: "t1",
      }),
    );
    expect(notify).toHaveBeenNthCalledWith(1, {
      title: "Launch",
      body: "Grace mentioned you.",
      chat: "g1",
      thread: "t1",
      message: "m-mention",
    });

    // all_bots is a T2 announcement, deduped by message.
    desktop.notify(
      messageAdded({
        message: "m-all",
        chat: "g1",
        author: { kind: "user", id: "u2" },
        all_bots: true,
      }),
    );
    desktop.notify(
      messageAdded({
        message: "m-all",
        chat: "g1",
        author: { kind: "user", id: "u2" },
        all_bots: true,
      }),
    );
    expect(notify).toHaveBeenNthCalledWith(2, {
      title: "Launch",
      body: "Grace mentioned everyone.",
      chat: "g1",
      message: "m-all",
    });

    // Explicit mentions covering every reader are also an announcement.
    desktop.notify(
      messageAdded({
        message: "m-explicit-all",
        chat: "g1",
        author: { kind: "user", id: "u2" },
        mentions: ["u1", "u2"],
      }),
    );
    expect(notify).toHaveBeenNthCalledWith(3, {
      title: "Launch",
      body: "Grace mentioned everyone.",
      chat: "g1",
      message: "m-explicit-all",
    });

    // A broadcast in a Group the account cannot read stays silent.
    desktop.notify(
      messageAdded({
        message: "m-outside",
        chat: "g-outside",
        author: { kind: "user", id: "u3" },
        all_bots: true,
      }),
    );
    expect(notify).toHaveBeenCalledTimes(3);
  });

  it("classifies RunFinished: Group/Board silent, 1:1 final reply T2, failure T1, and same-turn T1 suppression", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
      chats: () => [{ id: "h1", bot: "b1", bot_name: "Scout" }],
      groups: () => [group({ id: "g1", name: "Launch" })],
      boards: () => [{ board: "bd1", name: "Release" }],
      chatOf: (run) => {
        if (run.startsWith("g-")) return "g1";
        if (run.startsWith("b-")) return "bd1";
        return "h1";
      },
      botOf: () => "b1",
      isSubagent: () => false,
      muted: () => false,
    });

    desktop.notify(runFinished({ run: "g-ok", status: "succeeded", reply: "m-g-ok" }));
    desktop.notify(runFinished({ run: "b-ok", status: "succeeded", reply: "m-b-ok" }));
    desktop.notify(runFinished({ run: "h-cancel", status: "cancelled", reply: null }));
    desktop.notify(runFinished({ run: "h-noreply", status: "succeeded", reply: null }));
    expect(notify).not.toHaveBeenCalled();

    desktop.notify(runFinished({ run: "h-ok", status: "succeeded", reply: "m-ok" }));
    expect(notify).toHaveBeenNthCalledWith(1, {
      title: "Scout",
      body: "Finished.",
      chat: "h1",
      message: "m-ok",
    });

    desktop.notify(runFinished({ run: "g-fail", status: "failed", reply: null }));
    expect(notify).toHaveBeenNthCalledWith(2, {
      title: "Scout · Launch",
      body: "Could not finish.",
      chat: "g1",
      message: null,
    });

    // A T1 hard wait suppresses the Run's later RunFinished in the same turn.
    desktop.notify({
      seq: "60",
      at: "2026-01-01T00:00:00Z",
      kind: "neha.approval.requested",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: { approval: "a1", chat: "h1", acting: "u1", bot: "b1", run: "h-wait" },
    } as unknown as RecordEvent);
    desktop.notify(runFinished({ run: "h-wait", status: "succeeded", reply: "m-wait-reply" }));
    desktop.notify(runFinished({ run: "h-wait", status: "failed", reply: null }));

    // A soft summon suppresses its Run's finish as well.
    desktop.notify(
      summonAdded({
        summon: "s-1",
        run: "h-summon",
        chat: "h1",
        kind: "review",
        message: "m-summon",
      }),
    );
    desktop.notify(runFinished({ run: "h-summon", status: "succeeded", reply: "m-summon-reply" }));

    expect(notify).toHaveBeenCalledTimes(4);
    expect(notify).toHaveBeenNthCalledWith(3, {
      title: "Scout",
      body: "Needs your approval.",
      chat: "h1",
      message: null,
    });
    expect(notify).toHaveBeenNthCalledWith(4, {
      title: "Scout",
      body: "Ready for your review.",
      chat: "h1",
      message: "m-summon",
    });
  });

  it("suppresses succeeded finishes for process-event/follow-ups, allows Automation results, and keeps T1/T2 dedupe keys independent", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const origins = new Map<string, string>([
      ["h-process", "process_event"],
      ["g-auto", "automation"],
      ["h-pending", "user"],
    ]);
    const pending = new Set<string>(["h-pending"]);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
      chats: () => [{ id: "h1", bot: "b1", bot_name: "Scout" }],
      groups: () => [group({ id: "g1", name: "Launch" })],
      chatOf: (run) => (run === "g-auto" ? "g1" : "h1"),
      botOf: () => "b1",
      isSubagent: () => false,
      originOf: (run) => origins.get(run),
      hasPendingFollowUp: (run) => pending.has(run),
      muted: () => false,
    });

    desktop.notify(runFinished({ run: "h-process", status: "succeeded", reply: "m-1" }));
    desktop.notify(runFinished({ run: "h-pending", status: "succeeded", reply: "m-2" }));
    desktop.notify(runFinished({ run: "g-auto", status: "succeeded", reply: "m-3" }));
    expect(notify).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenCalledWith({
      title: "Scout · Launch",
      body: "Finished.",
      chat: "g1",
      message: "m-3",
    });

    // A T2 finish never dedupes a T1 failure for the same Run id.
    desktop.notify(runFinished({ run: "h-mixed", status: "succeeded", reply: "m-4" }));
    desktop.notify(runFinished({ run: "h-mixed", status: "failed", reply: null }));
    expect(notify).toHaveBeenCalledTimes(3);
    expect(notify).toHaveBeenNthCalledWith(2, {
      title: "Scout",
      body: "Finished.",
      chat: "h1",
      message: "m-4",
    });
    expect(notify).toHaveBeenNthCalledWith(3, {
      title: "Scout",
      body: "Could not finish.",
      chat: "h1",
      message: null,
    });
  });

  it("notifies failed Task transitions as T1, keeps completed silent, dedupes, and suppresses when focused", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    const hasFocus = vi.spyOn(document, "hasFocus").mockReturnValue(false);
    Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
      boards: () => [{ board: "bd1", name: "Release" }],
      tasks: () => [{ task: "k1", group: "bd1", thread: "tk1", root_message: "tk1", owner: "u1" }],
      chatOf: () => "bd1",
      botOf: () => "b1",
      isSubagent: () => false,
      muted: () => false,
    });

    desktop.notify(taskStateChanged({ task: "k1", state: "completed" }));
    expect(notify).not.toHaveBeenCalled();

    desktop.notify(taskStateChanged({ task: "k1", state: "failed" }));
    expect(notify).toHaveBeenNthCalledWith(1, {
      title: "Scout · Release",
      body: "Could not finish.",
      chat: "bd1",
      thread: "tk1",
      message: null,
    });

    desktop.notify(taskStateChanged({ task: "k1", state: "failed" }));
    expect(notify).toHaveBeenCalledTimes(1);

    // A User-authored failure stays silent.
    desktop.notify(
      taskStateChanged({
        task: "k-user",
        state: "failed",
        group: "bd1",
        author: { kind: "user", id: "u1" },
      }),
    );
    expect(notify).toHaveBeenCalledTimes(1);

    // Focused: a failed Task is a T1 failure that relies on the in-app Inbox.
    hasFocus.mockReturnValue(true);
    desktop.notify(taskStateChanged({ task: "k2", state: "failed", group: "bd1" }));
    expect(notify).toHaveBeenCalledTimes(1);
  });

  it("suppresses a RunFinished after a failed Task names its Run", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
      boards: () => [{ board: "bd1", name: "Release" }],
      tasks: () => [{ task: "k1", group: "bd1", thread: "tk1", root_message: "tk1", owner: "u1" }],
      chatOf: () => "bd1",
      botOf: () => "b1",
      isSubagent: () => false,
      muted: () => false,
    });

    desktop.notify(
      taskStateChanged({ task: "k1", state: "failed", group: "bd1", bot: "b1", run: "r-task" }),
    );
    desktop.notify(runFinished({ run: "r-task", status: "succeeded", reply: "m-task-reply" }));
    expect(notify).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenCalledWith({
      title: "Scout · Release",
      body: "Could not finish.",
      chat: "bd1",
      thread: "tk1",
      message: null,
    });
  });

  it("addresses a failed Task to route.owner and falls back to acting when the owner is unknown", () => {
    const notify = vi.fn();
    installDesktopNotify(notify);
    setWindowFocus(false);
    const desktop = createDesktopNotifications({
      accountId: () => "u1",
      bots: () => [{ id: "b1", owner: "u1", name: "Scout" } as unknown as Bot],
      boards: () => [{ board: "bd1", name: "Release" }],
      tasks: () => [
        {
          task: "k-other",
          group: "bd1",
          thread: "tk-other",
          root_message: "tk-other",
          owner: "u2",
        },
        { task: "k-mine", group: "bd1", thread: "tk-mine", root_message: "tk-mine", owner: "u1" },
        {
          task: "k-unowned",
          group: "bd1",
          thread: "tk-unowned",
          root_message: "tk-unowned",
          owner: "",
        },
      ],
      chatOf: () => "bd1",
      botOf: () => "b1",
      isSubagent: () => false,
      muted: () => false,
    });

    // Another User's failed Task stays silent even when this account acted.
    desktop.notify(taskStateChanged({ task: "k-other", state: "failed", acting: "u1" }));
    expect(notify).not.toHaveBeenCalled();

    // This account's failed Task notifies even when another User acted.
    desktop.notify(taskStateChanged({ task: "k-mine", state: "failed", acting: "u2" }));
    expect(notify).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenLastCalledWith({
      title: "Scout · Release",
      body: "Could not finish.",
      chat: "bd1",
      thread: "tk-mine",
      message: null,
    });

    // An empty owner falls back to the acting User.
    desktop.notify(taskStateChanged({ task: "k-unowned", state: "failed", acting: "u2" }));
    expect(notify).toHaveBeenCalledTimes(1);
    desktop.notify(taskStateChanged({ task: "k-unowned", state: "failed", acting: "u1" }));
    expect(notify).toHaveBeenCalledTimes(2);

    // An unknown route also falls back to the acting User.
    desktop.notify(
      taskStateChanged({ task: "k-missing", state: "failed", group: "bd1", acting: "u2" }),
    );
    expect(notify).toHaveBeenCalledTimes(2);
    desktop.notify(
      taskStateChanged({ task: "k-missing", state: "failed", group: "bd1", acting: "u1" }),
    );
    expect(notify).toHaveBeenCalledTimes(3);
  });
});
