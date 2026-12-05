// What the page asks the Space when it opens, and that every read it sends
// travels in a frame the Space's own decoder accepts. The fake Space refuses a
// frame whose args shape the real decoder would refuse, so a call site that
// names the wrong shape cannot reach its first Chat.
import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import App from "@/app/App";
import { ApiError, api } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { button, drain, element, mobile, openChat, renderApp, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

describe("App startup", () => {
  it("keeps a signed-out device sign-in on the approval page without workspace reads", async () => {
    history.replaceState({}, "", "/device?code=ABCD-2345");
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "login").mockResolvedValue(space.account);
    const view = render(() => <App />);
    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    flush(() => {
      fireEvent.input(element(view, 'input[name="display_name"]'), {
        target: { value: "Ada" },
      });
      fireEvent.input(element(view, 'input[name="password"]'), {
        target: { value: "password1" },
      });
    });
    flush(() => fireEvent.click(button(view, "Sign in")));

    await waitFor(() =>
      expect(element(view, ".terminal-approval__code").textContent).toBe("ABCD-2345"),
    );
    await waitFor(() => {
      expect(space.asked).toContain("space_settings");
      expect(space.asked).toContain("device_preview");
    });
    expect(space.asked).not.toContain("bot_list");
    expect(space.asked).not.toContain("chat_list");
    expect(space.asked).not.toContain("computer_list");
    expect(space.asked).not.toContain("preference_list");
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("?code=ABCD-2345");
  });

  it("keeps a signed-out device entry on /device without a code", async () => {
    history.replaceState({}, "", "/device");
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "login").mockResolvedValue(space.account);
    const view = render(() => <App />);
    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    flush(() => {
      fireEvent.input(element(view, 'input[name="display_name"]'), {
        target: { value: "Ada" },
      });
      fireEvent.input(element(view, 'input[name="password"]'), {
        target: { value: "password1" },
      });
    });
    flush(() => fireEvent.click(button(view, "Sign in")));

    await waitFor(() =>
      expect(element<HTMLInputElement>(view, 'input[name="device_code"]')).toBeTruthy(),
    );
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");
    expect(space.asked).not.toContain("bot_list");
    expect(space.asked).not.toContain("chat_list");
    expect(space.asked).not.toContain("computer_list");
    expect(space.asked).not.toContain("preference_list");
  });

  it("returns to Boot while a signed-in workspace is loading", async () => {
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "login").mockResolvedValue(space.account);
    const view = render(() => <App />);
    await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
    const release = space.holdCommand("bot_list");
    try {
      flush(() => {
        fireEvent.input(element(view, 'input[name="display_name"]'), {
          target: { value: "Ada" },
        });
        fireEvent.input(element(view, 'input[name="password"]'), {
          target: { value: "password1" },
        });
      });
      flush(() => fireEvent.click(button(view, "Sign in")));
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      expect(view.container.querySelector(".boot")).toBeTruthy();
      expect(view.container.querySelector(".app")).toBeNull();
      expect(view.container.querySelector(".setup")).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
  });

  it("shows an invitation even when the browser is already signed in", async () => {
    history.replaceState({}, "", "/invite#secret1");
    const view = renderApp();
    try {
      // The Space answers `/api/me` with an account, and the invitation page
      // still opens: it joins a new User, not the signed-in one.
      await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
      expect(view.container.textContent).toContain("Join this Space");
      expect(view.container.querySelector(".roster")).toBeNull();
    } finally {
      history.replaceState({}, "", "/");
    }
  });

  it("loads the workspace through frames the Space's decoder accepts", async () => {
    const view = await openChat();

    // The fake Space refuses a unit command that carries args and an argument
    // command that carries none, so these four reads arriving is the call sites
    // naming the shape the real decoder needs.
    expect(space.asked.slice(0, 4)).toEqual([
      "provider_list",
      "model_list",
      "bot_list",
      "chat_list",
    ]);
    // The lists loaded: the Chat they named is open and nothing failed.
    expect(view.container.querySelector("form.composer")).toBeTruthy();
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
  });

  it("opens the automatic Neha Chat after the first Provider connection", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    const view = renderApp();

    await waitFor(() => expect(element(view, 'input[name="base_url"]')).toBeTruthy());
    flush(() => {
      fireEvent.input(element(view, 'input[name="base_url"]'), {
        target: { value: "http://127.0.0.1:8000/v1" },
      });
      fireEvent.input(element(view, 'input[name="api_key"]'), { target: { value: "sk-test" } });
      fireEvent.input(element(view, 'input[name="model"]'), { target: { value: "atlas" } });
    });
    await waitFor(() => expect(button(view, "Connect Provider").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Connect Provider")));

    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Neha"));
    expect(view.container.querySelector(".setup")).toBeNull();
    expect(view.container.querySelector('input[name="bot_name"]')).toBeNull();
    expect(space.primaryBot).not.toBeNull();
    expect(space.chats[0]?.bot).toBe(space.primaryBot);
    await drain();
  });

  it("keeps the opening surface until the Space's workspace has loaded", async () => {
    const release = space.holdCommand("bot_list");
    const view = renderApp();
    try {
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      // The account is known, but the lists are not. Painting the signed-in
      // frame now would show first-run setup before the real roster arrives.
      expect(view.container.querySelector(".boot")).toBeTruthy();
      expect(view.container.querySelector(".app")).toBeNull();
      expect(view.container.querySelector(".setup")).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    expect(view.container.querySelector(".boot")).toBeNull();
  });

  it("restores a phone's Chat before painting its roster", async () => {
    history.replaceState({ chat: space.chat.id, view: "chats" }, "");
    mobile();
    const release = space.holdCommand("bot_list");
    const view = renderApp();
    try {
      try {
        await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
        expect(view.container.querySelector(".boot")).toBeTruthy();
        expect(view.container.querySelector(".roster")).toBeNull();
      } finally {
        release();
      }
      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
      expect(view.container.querySelector(".boot")).toBeNull();
    } finally {
      history.replaceState(null, "", "/");
    }
  });

  it("does not wait for Conversation previews before painting the first Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    let releasePreview = () => {};
    const preview = new Promise<void>((resolve) => {
      releasePreview = resolve;
    });
    space.chatDelay = async (id) => {
      if (id === space.otherChat.id) await preview;
    };
    const view = renderApp();
    try {
      await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
      expect(view.container.querySelector(".boot")).toBeNull();
    } finally {
      releasePreview();
      space.chatDelay = null;
    }
  });

  it("shows a read failure instead of first-run setup and retries in place", async () => {
    space.refuse = { provider_list: new Error("read failed") };
    const view = renderApp();
    try {
      await waitFor(() =>
        expect(element(view, ".select-chat h2").textContent).toBe("Could not read the Space"),
      );
      expect(view.container.querySelector(".setup")).toBeNull();
      expect(view.container.textContent).toContain("Could not read Bots.");

      space.refuse = {};
      const retry = view.container.querySelector<HTMLButtonElement>(".select-chat .btn--primary");
      expect(retry?.textContent).toBe("Try again");
      flush(() => retry && fireEvent.click(retry));
      await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
      expect(view.container.querySelector(".select-chat")).toBeNull();
    } finally {
      space.refuse = {};
    }
  });

  it("asks to reload when the Space serves another build and keeps the page when declined", async () => {
    document.head.insertAdjacentHTML("beforeend", '<meta name="neha-build" content="page-a" />');
    space.helloRelease = "space-b";
    const view = renderApp();
    try {
      await waitFor(() => expect(view.container.querySelector('[role="dialog"]')).toBeTruthy());
      expect(view.container.querySelector('[role="dialog"]')?.textContent).toContain(
        "Space version changed",
      );
      const later = view.container.querySelector<HTMLButtonElement>(".confirm-dialog .btn--quiet");
      await waitFor(() => expect(document.activeElement).toBe(later));
      flush(() => later && fireEvent.click(later));
      await waitFor(() => expect(view.container.querySelector('[role="dialog"]')).toBeNull());
      expect(view.container.querySelector("form.composer")).toBeTruthy();
    } finally {
      document.querySelector('meta[name="neha-build"]')?.remove();
      space.helloRelease = null;
    }
  });

  it("replaces the client when the Space refuses this page's protocol", async () => {
    space.outdatedRelease = "space-b";
    const view = renderApp();
    try {
      await waitFor(() =>
        expect(view.container.querySelector(".offline__title")?.textContent).toBe(
          "This page needs a reload",
        ),
      );
      expect(view.container.querySelector(".setup")).toBeNull();
      expect(view.container.querySelector(".roster")).toBeNull();
      expect(view.container.querySelector('[role="dialog"]')).toBeNull();
    } finally {
      space.outdatedRelease = null;
    }
  });

  it("retries a failed refresh from the open Chat's banner", async () => {
    const view = await openChat();
    space.refuse.provider_list = new Error("the list read failed");
    space.handlers?.onEvent?.({
      seq: "1",
      kind: "neha.provider.added",
      version: 1,
      at: "2026-01-01T00:00:01.000Z",
      author: { kind: "user", id: "u1" },
      data: { provider: space.providers[0]?.id ?? "p1" },
    });
    try {
      await waitFor(() => expect(view.container.querySelector(".banner__retry")).toBeTruthy());
      expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
      space.refuse = {};
      flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".banner__retry")));
      await waitFor(() => expect(view.container.querySelector(".banner__retry")).toBeNull());
      expect(view.container.querySelector("form.composer")).toBeTruthy();
    } finally {
      space.refuse = {};
    }
  });

  it("runs the phone restore when a queued read is the first success", async () => {
    history.replaceState({ chat: space.chat.id, view: "chats" }, "");
    mobile();
    space.refuse.provider_list = new Error("the list read failed");
    const view = renderApp();
    try {
      await waitFor(() =>
        expect(element(view, ".select-chat h2").textContent).toBe("Could not read the Space"),
      );
      space.refuse = {};
      await waitFor(() => expect(space.handlers).not.toBeNull());
      space.handlers?.onEvent?.({
        seq: "1",
        kind: "neha.provider.added",
        version: 1,
        at: "2026-01-01T00:00:01.000Z",
        author: { kind: "user", id: "u1" },
        data: { provider: space.providers[0]?.id ?? "p1" },
      });
      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    } finally {
      space.refuse = {};
      history.replaceState({}, "", "/");
    }
  });

  it("offers the workspace retry on the setup surface after a failed refresh", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    space.groups = [];
    const view = renderApp();
    try {
      await waitFor(() => expect(element(view, 'input[name="base_url"]')).toBeTruthy());
      await waitFor(() => expect(space.handlers).not.toBeNull());
      space.refuse.bot_list = new Error("the list read failed");
      space.handlers?.onEvent?.({
        seq: "1",
        kind: "neha.provider.added",
        version: 1,
        at: "2026-01-01T00:00:01.000Z",
        author: { kind: "user", id: "u1" },
        data: { provider: "p1" },
      });
      await waitFor(() =>
        expect(view.container.querySelector(".setup .banner__retry")).toBeTruthy(),
      );
      space.refuse = {};
      flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".setup .banner__retry")));
      await waitFor(() => expect(view.container.querySelector(".setup .banner__retry")).toBeNull());
      expect(view.container.querySelector(".setup")).toBeTruthy();
    } finally {
      space.refuse = {};
    }
  });

  it("opens the Chat and Message a notification names when a queued read is the first success", async () => {
    space.messages = [
      {
        id: "m1",
        chat: space.chat.id,
        author: { kind: "bot", id: space.bot.id },
        acting: space.account.id,
        text: "Done.",
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: null,
        file: null,
      },
    ];
    history.replaceState(null, "", `/?chat=${space.chat.id}&message=m1`);
    mobile();
    const scroll = vi.fn();
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scroll as unknown as typeof Element.prototype.scrollIntoView;
    const release = space.holdCommand("provider_list");
    const view = renderApp();
    try {
      await waitFor(() => expect(space.holds.provider_list).toHaveLength(0));
      await waitFor(() => expect(space.handlers).not.toBeNull());
      // A notification arrives while the first read is still pending. The event
      // queues a reread; the first read then fails, so the queued read is the
      // page's first successful snapshot.
      space.handlers?.onEvent?.({
        seq: "1",
        kind: "neha.provider.added",
        version: 1,
        at: "2026-01-01T00:00:01.000Z",
        author: { kind: "user", id: "u1" },
        data: { provider: "p1" },
      });
      let refusals = 1;
      space.refuse = new Proxy(
        {},
        {
          get: (_target, key) =>
            key === "provider_list" && refusals-- > 0
              ? new Error("the first list read failed")
              : undefined,
        },
      ) as Record<string, Error>;
      release();
      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
      await waitFor(() => expect(view.container.querySelector('[data-message="m1"]')).toBeTruthy());
      // The link names the Message, so opening the Chat lands on it rather than
      // merely rendering it somewhere in the stream.
      await waitFor(() => expect(scroll).toHaveBeenCalled());
      expect(location.search).toBe("");
    } finally {
      space.refuse = {};
      if (original) Element.prototype.scrollIntoView = original;
      history.replaceState({}, "", "/");
    }
  });
});
