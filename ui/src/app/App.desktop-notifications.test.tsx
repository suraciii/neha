import { waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Author, EventKind, RecordEvent } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { openChat, record, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function desktop(notify: (payload: unknown) => void): void {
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

function unmutedSpace(): void {
  space.storedNotificationMutes = [];
}

function recordFor(
  acting: string | null,
  kind: EventKind,
  data: Record<string, unknown>,
  author: Author = { kind: "bot", id: "b1" },
): void {
  space.seq += 1;
  space.handlers?.onEvent?.({
    seq: String(space.seq),
    kind,
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author,
    acting,
    data,
  } as unknown as RecordEvent);
}

afterEach(() => {
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("desktop notifications", () => {
  it("names the Run's own Bot and follows its Bot mute in a background Chat", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    space.storedNotificationMutes = [{ scope: { kind: "bot", bot: "b2" }, muted: true }];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record("neha.run.queued", {
      run: "r2",
      chat: "h2",
      bot: "b2",
      message: "m2",
      origin: "user",
      command: "c2",
    });
    record(
      "neha.run.finished",
      {
        run: "r2",
        status: "succeeded",
        reply: "mr2",
        usage: {
          uncached_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 0,
          reasoning: 0,
          web_search_requests: 0,
        },
        error: null,
      },
      { kind: "bot", id: "b2" },
    );

    await waitFor(() => expect(space.asked).toContain("notification_list"));
    expect(notify).not.toHaveBeenCalled();
  });

  it("follows a Group mute for a Group Run's desktop notice", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record("neha.run.queued", {
      run: "r3",
      chat: "g1",
      bot: "b1",
      message: "m3",
      origin: "user",
      command: "c3",
    });
    record(
      "neha.run.finished",
      {
        run: "r3",
        status: "succeeded",
        reply: "mr3",
        usage: {
          uncached_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 0,
          reasoning: 0,
          web_search_requests: 0,
        },
        error: null,
      },
      { kind: "bot", id: "b1" },
    );

    await waitFor(() => expect(space.asked).toContain("notification_list"));
    expect(notify).not.toHaveBeenCalled();
  });

  it("reports a failed Run that wrote no reply, once per Run", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    unmutedSpace();
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record("neha.run.queued", {
      run: "r2",
      chat: "h2",
      bot: "b2",
      message: "m2",
      origin: "user",
      command: "c2",
    });
    const failed = {
      run: "r2",
      status: "failed",
      reply: null,
      usage: {
        uncached_input: 0,
        cache_read: 0,
        cache_write: 0,
        output: 0,
        reasoning: 0,
        web_search_requests: 0,
      },
      error: "the Provider failed",
    };
    record("neha.run.finished", failed, { kind: "bot", id: "b2" });
    record("neha.run.finished", failed, { kind: "bot", id: "b2" });

    await waitFor(() =>
      expect(notify).toHaveBeenCalledWith({
        title: "Quill",
        body: "Could not finish.",
        chat: "h2",
        message: null,
      }),
    );
    expect(notify).toHaveBeenCalledTimes(1);
  });

  it("does not report a muted Bot's failed Run", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    space.storedNotificationMutes = [{ scope: { kind: "bot", bot: "b2" }, muted: true }];
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record("neha.run.queued", {
      run: "r5",
      chat: "h2",
      bot: "b2",
      message: "m5",
      origin: "user",
      command: "c5",
    });
    record(
      "neha.run.finished",
      {
        run: "r5",
        status: "failed",
        reply: null,
        usage: {
          uncached_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 0,
          reasoning: 0,
          web_search_requests: 0,
        },
        error: "the Provider failed",
      },
      { kind: "bot", id: "b2" },
    );
    // The event dispatch is synchronous; draining one microtask is enough to
    // prove no deferred notice is queued behind it.
    await Promise.resolve();
    expect(notify).not.toHaveBeenCalled();
  });

  it("reports a background Chat's result with that Bot's name", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    unmutedSpace();
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record("neha.run.queued", {
      run: "r2",
      chat: "h2",
      bot: "b2",
      message: "m2",
      origin: "user",
      command: "c2",
    });
    record(
      "neha.run.finished",
      {
        run: "r2",
        status: "succeeded",
        reply: "mr2",
        usage: {
          uncached_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 1,
          reasoning: 0,
          web_search_requests: 0,
        },
        error: null,
      },
      { kind: "bot", id: "b2" },
    );

    await waitFor(() =>
      expect(notify).toHaveBeenCalledWith({
        title: "Quill",
        body: "Finished.",
        chat: "h2",
        message: "mr2",
      }),
    );
  });

  it("reports an unanswered takeover request once without its work content", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    unmutedSpace();
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record("neha.run.queued", {
      run: "r2",
      chat: "h2",
      bot: "b2",
      message: "m2",
      origin: "user",
      command: "c2",
    });
    const waiting = {
      run: "r2",
      reason: "control_request",
      text: "Type the bank code from my phone.",
      answer: null,
      request: "q1",
    };
    record("neha.run.waiting", waiting, { kind: "bot", id: "b1" });
    record("neha.run.waiting", waiting, { kind: "bot", id: "b1" });

    await waitFor(() =>
      expect(notify).toHaveBeenCalledWith({
        title: "Quill",
        body: "Waiting for you to take control.",
        chat: "h2",
        message: null,
      }),
    );
    expect(notify).toHaveBeenCalledTimes(1);
    expect(JSON.stringify(notify.mock.calls)).not.toContain("bank code");
  });

  it("names the event author when the Run's Bot was not recorded", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    unmutedSpace();
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record("neha.run.queued", {
      run: "r2",
      chat: "h2",
      message: "m2",
      origin: "user",
      command: "c2",
    });
    record(
      "neha.run.waiting",
      { run: "r2", reason: "control_request", text: null, answer: null, request: "q1" },
      { kind: "bot", id: "b2" },
    );

    await waitFor(() =>
      expect(notify).toHaveBeenCalledWith({
        title: "Quill",
        body: "Waiting for you to take control.",
        chat: "h2",
        message: null,
      }),
    );
  });

  it("names the Bot when a calibrated private Chat active_run finishes without run.queued", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    unmutedSpace();
    space.chats = [space.chat, { ...space.otherChat, status: "working", active_run: "r-cal" }];
    space.extraBots = [space.otherBot];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record(
      "neha.run.finished",
      {
        run: "r-cal",
        status: "succeeded",
        reply: "mr-cal",
        usage: {
          uncached_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 1,
          reasoning: 0,
          web_search_requests: 0,
        },
        error: null,
      },
      { kind: "bot", id: "b2" },
    );

    await waitFor(() =>
      expect(notify).toHaveBeenCalledWith({
        title: "Quill",
        body: "Finished.",
        chat: "h2",
        message: "mr-cal",
      }),
    );
  });

  it("honors Bot Mute when a calibrated private Chat active_run finishes without run.queued", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    space.storedNotificationMutes = [{ scope: { kind: "bot", bot: "b2" }, muted: true }];
    space.chats = [
      space.chat,
      { ...space.otherChat, status: "working", active_run: "r-cal-muted" },
    ];
    space.extraBots = [space.otherBot];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record(
      "neha.run.finished",
      {
        run: "r-cal-muted",
        status: "succeeded",
        reply: "mr-cal-muted",
        usage: {
          uncached_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 1,
          reasoning: 0,
          web_search_requests: 0,
        },
        error: null,
      },
      { kind: "bot", id: "b2" },
    );

    await Promise.resolve();
    expect(notify).not.toHaveBeenCalled();
  });

  it("ignores control waits, answered takeover requests, and another User's waits", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    unmutedSpace();
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record("neha.run.queued", {
      run: "r2",
      chat: "h2",
      bot: "b2",
      message: "m2",
      origin: "user",
      command: "c2",
    });
    const takeover = {
      run: "r2",
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q1",
    };
    record(
      "neha.run.waiting",
      { run: "r2", reason: "control", text: null, answer: null, request: null },
      { kind: "bot", id: "b2" },
    );
    record("neha.run.waiting", { ...takeover, answer: "take_control" }, { kind: "bot", id: "b2" });
    record("neha.run.waiting", { ...takeover, answer: "not_now" }, { kind: "bot", id: "b2" });
    recordFor("u2", "neha.run.waiting", takeover, { kind: "bot", id: "b2" });
    await Promise.resolve();

    expect(notify).not.toHaveBeenCalled();
  });

  it("ignores takeover requests for a muted Bot, a Subagent, or without a known Chat", async () => {
    const notify = vi.fn();
    desktop(notify);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    space.storedNotificationMutes = [{ scope: { kind: "bot", bot: "b2" }, muted: true }];
    await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));

    record("neha.run.queued", {
      run: "r2",
      chat: "h2",
      bot: "b2",
      message: "m2",
      origin: "user",
      command: "c2",
    });
    record(
      "neha.run.waiting",
      { run: "r2", reason: "control_request", text: null, answer: null, request: "q1" },
      { kind: "bot", id: "b2" },
    );
    record("neha.run.queued", {
      run: "r3",
      chat: "h1",
      bot: "b1",
      message: "m3",
      origin: "subagent",
      subagent: "s1",
      subagent_title: "Research",
      subagent_parent: "r1",
      command: "c3",
    });
    record(
      "neha.run.waiting",
      { run: "r3", reason: "control_request", text: null, answer: null, request: "q2" },
      { kind: "bot", id: "b1" },
    );
    record(
      "neha.run.waiting",
      { run: "unknown", reason: "control_request", text: null, answer: null, request: "q3" },
      { kind: "bot", id: "b1" },
    );
    await Promise.resolve();

    expect(notify).not.toHaveBeenCalled();
  });
});
