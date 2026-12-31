// The screen panel: a Chat with a Bot on a Hosted Computer offers it, opens on
// the Bot's screen, and derives safe screen intent from restored Runs.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ScreenCallbacks } from "@/pages/chat/model/screen";
import { emitComputerChanged, space } from "@/test/fakeSpace";
import { desktop, element, openChat, openComputerPanel, record, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const screenState = vi.hoisted(() => ({
  opened: [] as string[],
  closed: [] as string[],
  callbacks: [] as ScreenCallbacks[],
}));

vi.mock("@/pages/chat/model/screen", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/pages/chat/model/screen")>()),
  openScreen: (_target: HTMLElement, bot: string, callbacks: ScreenCallbacks) => {
    screenState.opened.push(bot);
    screenState.callbacks.push(callbacks);
    return {
      claim: vi.fn(),
      release: vi.fn(),
      send: vi.fn(),
      close: () => {
        screenState.closed.push(bot);
      },
    };
  },
}));

useView();

beforeEach(() => {
  screenState.opened.length = 0;
  screenState.closed.length = 0;
  screenState.callbacks.length = 0;
  const originalWarn = console.warn.bind(console);
  vi.spyOn(console, "warn").mockImplementation((...args: unknown[]) => {
    if (args[0] === "[neha:screen]") return;
    originalWarn(...args);
  });
});

describe("the screen panel", () => {
  it("opens a Bot's screen from its Chat and closes again", async () => {
    space.bot.computer = "p5";
    const view = await openChat();

    const toggle = element(view, ".chat__screen") as HTMLButtonElement;
    expect(toggle).toBeTruthy();
    fireEvent.click(toggle);

    // The screen bundle is requested on first open. Wait for the panel itself,
    // not the Loading fallback the panel shares with the static boot state.
    await waitFor(() => expect(screenState.opened).toEqual([space.bot.id]));
    expect(element(view, ".screen__state").textContent).toContain("Starting");

    fireEvent.click(element(view, ".screen__close"));
    await waitFor(() => expect(view.container.querySelector(".screen")).toBeNull());
    await waitFor(() => expect(screenState.closed).toEqual([space.bot.id]));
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

  it("reports the Screen phase to the Computer panel and clears it on close", async () => {
    desktop();
    space.bot.computer = "p5";
    const view = await openChat();
    const panel = await openComputerPanel(view);
    const openScreen = () => within(panel).getByRole("button", { name: /Open screen/ });

    fireEvent.click(openScreen());
    await waitFor(() => expect(screenState.callbacks).toHaveLength(1));
    await waitFor(() => expect(within(panel).getByText("Screen is starting…")).toBeTruthy());

    flush(() => screenState.callbacks[0]?.onState("live", null));
    await waitFor(() => expect(within(panel).getByText("Screen is open")).toBeTruthy());
    flush(() => screenState.callbacks[0]?.onState("failed", "disconnected"));
    await waitFor(() => expect(within(panel).getByText("Screen unavailable")).toBeTruthy());

    fireEvent.click(
      within(view.getByLabelText("The Bot's screen")).getByRole("button", {
        name: "Hide the screen",
      }),
    );
    await waitFor(() => expect(view.queryByLabelText("The Bot's screen")).toBeNull());
    await waitFor(() => expect(within(panel).getByText("Open screen")).toBeTruthy());
    // A late callback from the closed panel does not repaint the row.
    flush(() => screenState.callbacks[0]?.onState("live", null));
    await waitFor(() => expect(within(panel).getByText("Open screen")).toBeTruthy());

    // Reopening starts from the panel's starting phase, never a stale live one.
    fireEvent.click(openScreen());
    await waitFor(() => expect(screenState.callbacks).toHaveLength(2));
    await waitFor(() => expect(within(panel).getByText("Screen is starting…")).toBeTruthy());
  });
});

describe("the Screen intent of a restored Run", () => {
  it("derives the intent from run_show arguments and clears it on failure", async () => {
    space.bot.computer = "p5";
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = {
      status: "running",
      steps: [{ index: 1, tool_calls: 1 }],
      actions: [
        {
          id: "act1",
          step: 1,
          tool: "screen_act",
          server: null,
          computer: null,
          arguments: { actions: [{ kind: "left_click", x: 10, y: 20 }] },
          status: "unknown",
        },
      ],
    };
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    fireEvent.click(element(view, ".chat__screen"));
    await waitFor(() => expect(screenState.callbacks).toHaveLength(1));
    flush(() => screenState.callbacks[0]?.onState("live", null));
    // run_show cannot prove that an Unknown action is still running; the
    // restored action stays unknown and shows no gesture.
    expect(view.container.querySelector(".screen__intent")).toBeNull();

    // The replayed start is the proof: the known action becomes the current
    // running action and its safe intent appears.
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "screen_act",
      server: null,
      computer: null,
      arguments: { actions: [{ kind: "left_click", x: 10, y: 20 }] },
    });
    await waitFor(() =>
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…"),
    );

    // The Run fails without a settled action row; the restored activity now
    // carries the failure and the Screen must drop the gesture.
    space.runs.r1 = {
      ...space.runs.r1,
      status: "failed",
      error: "the Provider failed",
    };
    space.resume([]);
    await waitFor(() => expect(view.container.querySelector(".screen__intent")).toBeNull());
  });

  it("keeps a restored type-secret intent free of entry, field, and text", async () => {
    space.bot.computer = "p5";
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = {
      status: "running",
      steps: [{ index: 1, tool_calls: 1 }],
      actions: [
        {
          id: "act1",
          step: 1,
          tool: "screen_act",
          server: null,
          computer: null,
          arguments: {
            actions: [
              {
                kind: "type_secret",
                entry: "amazon-login",
                field: "password",
                text: "hunter2",
              },
            ],
          },
          status: "unknown",
        },
      ],
    };
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    fireEvent.click(element(view, ".chat__screen"));
    await waitFor(() => expect(screenState.callbacks).toHaveLength(1));
    flush(() => screenState.callbacks[0]?.onState("live", null));
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "screen_act",
      server: null,
      computer: null,
      arguments: {
        actions: [
          {
            kind: "type_secret",
            entry: "amazon-login",
            field: "password",
            text: "hunter2",
          },
        ],
      },
    });
    await waitFor(() =>
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe(
        "Typing a saved secret…",
      ),
    );
    for (const forbidden of ["amazon-login", "password", "hunter2"]) {
      expect(view.container.textContent).not.toContain(forbidden);
    }
  });

  it("keeps another Computer's action off the Bot's Home screen", async () => {
    space.bot.computer = "p5";
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = {
      status: "running",
      steps: [{ index: 1, tool_calls: 2 }],
      actions: [
        {
          id: "act-home",
          step: 1,
          tool: "screen_act",
          server: null,
          computer: null,
          arguments: { actions: [{ kind: "left_click", x: 10, y: 20 }] },
          status: "unknown",
        },
        {
          id: "act-other",
          step: 1,
          tool: "screen_act",
          server: null,
          computer: "p6",
          arguments: { actions: [{ kind: "mouse_move", x: 30, y: 40 }] },
          status: "unknown",
        },
      ],
    };
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    fireEvent.click(element(view, ".chat__screen"));
    await waitFor(() => expect(screenState.callbacks).toHaveLength(1));
    flush(() => screenState.callbacks[0]?.onState("live", null));

    // The Home action (computer: null) belongs to the shown Bot's screen; the
    // action naming another Computer must not replace it even though it is
    // newer in the same Run.
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act-home",
      tool: "screen_act",
      server: null,
      computer: null,
      arguments: { actions: [{ kind: "left_click", x: 10, y: 20 }] },
    });
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act-other",
      tool: "screen_act",
      server: null,
      computer: "p6",
      arguments: { actions: [{ kind: "mouse_move", x: 30, y: 40 }] },
    });
    await waitFor(() =>
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…"),
    );
  });
});
