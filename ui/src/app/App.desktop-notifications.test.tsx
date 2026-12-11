import { waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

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
      },
      error: "the Provider failed",
    };
    record("neha.run.finished", failed, { kind: "bot", id: "b2" });
    record("neha.run.finished", failed, { kind: "bot", id: "b2" });

    await waitFor(() =>
      expect(notify).toHaveBeenCalledWith({
        title: "Quill",
        body: "Quill could not finish.",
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
        },
        error: null,
      },
      { kind: "bot", id: "b2" },
    );

    await waitFor(() =>
      expect(notify).toHaveBeenCalledWith({
        title: "Quill",
        body: "Quill finished.",
        chat: "h2",
        message: "mr2",
      }),
    );
  });
});
