// The Chat shell through the real App entry: setup, a Group-only conversation,
// and the surfaces that replace the Chat's main-area layout.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Group } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import {
  element,
  openBotPanel,
  openChat,
  openPlugins,
  renderApp,
  rosterRow,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function shellClass(view: View): string {
  return element(view, ".app").className;
}

function usersOnlyGroup(): Group {
  return {
    id: "g-people",
    owner: "u1",
    name: "People",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
  };
}

describe("the Chat shell", () => {
  it("shows setup when the Space has no conversation", async () => {
    // Setup is the Provider step. A default Model would already make the
    // Space runnable, so this fixture has neither a Provider nor a Model.
    space.providers = [];
    space.models = [];
    space.chats = [];
    const view = renderApp();

    await waitFor(() => expect(view.container.querySelector(".setup")).toBeTruthy());
    expect(shellClass(view)).toBe("app app--setup");
    expect(view.container.querySelector(".select-chat")).toBeNull();
    expect(view.container.querySelector(".chat-pane")).toBeNull();
  });

  it("shows the empty Space instead of setup when a default Model exists", async () => {
    // A Space that can already run a Bot never asks for a Provider or a
    // first Bot. The roster and its empty state own the main area until a
    // Conversation opens.
    space.chats = [];
    const view = renderApp();

    await waitFor(() => expect(view.container.querySelector(".select-chat")).toBeTruthy());
    expect(view.container.querySelector(".setup")).toBeNull();
    expect(shellClass(view)).toBe("app");
  });

  it("keeps an existing Chat when the Space has no Provider", async () => {
    space.providers = [];
    const view = renderApp();

    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    expect(shellClass(view)).toBe("app app--detail app--chat");
    expect(view.container.querySelector(".setup")).toBeNull();
  });

  it("opens a Users-only Group as a Chat surface even when the Space lists no Bots", async () => {
    space.chats = [];
    space.groups = [usersOnlyGroup()];
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "People")).toBeTruthy());
    expect(shellClass(view)).toBe("app");
    expect(view.container.querySelector(".select-chat")).toBeTruthy();

    flush(() => fireEvent.click(rosterRow(view, "People")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("People"),
    );
    expect(shellClass(view)).toBe("app app--detail app--chat");
    expect(view.container.querySelector(".chat-pane")).toBeTruthy();
  });

  it("gives Bot details and libraries the main area instead of the Chat layout", async () => {
    const view = await openChat();
    expect(shellClass(view)).toBe("app app--detail app--chat");

    await openBotPanel(view);
    await waitFor(() => expect(shellClass(view)).toBe("app app--detail"));
    expect(view.container.querySelector(".chat-pane")).toBeNull();

    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() => expect(view.container.querySelector(".chat-pane")).toBeTruthy());
    expect(shellClass(view)).toBe("app app--detail app--chat");

    await openPlugins(view);
    await waitFor(() => {
      expect(shellClass(view)).toContain("app--library");
      expect(shellClass(view)).not.toContain("app--chat");
    });
    expect(view.container.querySelector(".chat-pane")).toBeNull();
  });
});
