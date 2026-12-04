// The screen panel: a Chat with a Bot on a Hosted Computer offers it, and the
// panel opens on the Bot's screen. The picture itself is a remote frame buffer
// over a WebSocket, so the panel is checked with the transport stood in.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";

import { emitComputerChanged, space } from "@/test/fakeSpace";
import { element, openChat, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const opened: string[] = [];
const closed: string[] = [];
vi.mock("@/pages/chat/model/screen", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/pages/chat/model/screen")>()),
  openScreen: (_target: HTMLElement, bot: string) => {
    opened.push(bot);
    return {
      close: () => {
        closed.push(bot);
      },
    };
  },
}));

useView();

describe("the screen panel", () => {
  it("opens a Bot's screen from its Chat and closes again", async () => {
    space.bot.computer = "p5";
    const view = await openChat();

    const toggle = element(view, ".chat__screen") as HTMLButtonElement;
    expect(toggle).toBeTruthy();
    fireEvent.click(toggle);

    // The screen bundle is requested on first open. Wait for the panel itself,
    // not the Loading fallback the panel shares with the static boot state.
    await waitFor(() => expect(opened).toEqual([space.bot.id]));
    expect(element(view, ".screen__state").textContent).toContain("Starting");

    fireEvent.click(element(view, ".screen__close"));
    await waitFor(() => expect(view.container.querySelector(".screen")).toBeNull());
    await waitFor(() => expect(closed).toEqual([space.bot.id]));
  });

  it("offers no screen for a Bot on a Computer without one", async () => {
    space.bot.computer = "p1";
    const view = await openChat();
    expect(view.container.querySelector(".chat__screen")).toBeNull();
  });

  it("updates the Screen entry and closes it when a Hosted capability changes", async () => {
    space.bot.computer = "p5";
    space.hostedComputer.screen = false;
    const view = await openChat();
    expect(view.container.querySelector(".chat__screen")).toBeNull();

    space.hostedComputer.screen = true;
    emitComputerChanged(space.hostedComputer.id);
    await waitFor(() => expect(view.container.querySelector(".chat__screen")).toBeTruthy());
    fireEvent.click(element(view, ".chat__screen"));
    await waitFor(() => expect(view.container.querySelector(".screen")).toBeTruthy());

    space.hostedComputer.screen = false;
    emitComputerChanged(space.hostedComputer.id);
    await waitFor(() => expect(view.container.querySelector(".chat__screen")).toBeNull());
    expect(view.container.querySelector(".screen")).toBeNull();
  });
});
