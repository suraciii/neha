// The window's title names the Space the page shows and counts what waits for
// the User there, in the one shape the desktop shell parses. The browser client
// names the host it was opened on.
import { waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import { space } from "./test/fakeSpace";
import { openChat, renderApp, useView } from "./test/view";

vi.mock("./lib/ws", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/ws")>()),
  Commands: (await import("./test/fakeSpace")).FakeCommands,
}));

useView();

afterEach(() => {
  document.title = "";
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
});

describe("the window title", () => {
  it("names the host when the browser client has nothing waiting", async () => {
    await openChat();
    await waitFor(() => expect(document.title).toBe("localhost — Neha"));
  });

  it("puts the count of what waits in front of the name", async () => {
    // One approval waits in a Chat the page is not reading: the attention list
    // the roster reads also carries the count the shell parses.
    space.chats = [space.chat, space.otherChat];
    space.approvals.push({
      approval: "a-r2",
      run: "r2",
      bot: "b2",
      chat: "h2",
      action: "act-r2",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
    });
    renderApp();
    await waitFor(() => expect(document.title).toBe("(1) localhost — Neha"));
  });

  it("names the Space the desktop shell names", async () => {
    (window as Window).nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn().mockResolvedValue("Acme Studio"),
      onSpaceAttention: vi.fn(() => () => {}),
    };
    renderApp();
    await waitFor(() => expect(document.title).toBe("Acme Studio — Neha"));
  });
});
