// A reopened Chat restores a running Run from run_show, but an Unknown action
// there cannot prove it is still running. A replayed ActionStarted supplies
// that evidence and the safe intent; a failed Run takes the gesture down.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ScreenCallbacks } from "@/pages/chat/model/screen";
import { space } from "@/test/fakeSpace";
import { element, openChat, record, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const opened = vi.hoisted(() => ({ callbacks: [] as ScreenCallbacks[] }));

vi.mock("@/pages/chat/model/screen", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/pages/chat/model/screen")>()),
  openScreen: (_target: HTMLElement, _bot: string, callbacks: ScreenCallbacks) => {
    opened.callbacks.push(callbacks);
    return { claim: vi.fn(), release: vi.fn(), send: vi.fn(), close: vi.fn() };
  },
}));

useView();

describe("the Screen intent of a restored Run", () => {
  beforeEach(() => {
    opened.callbacks.length = 0;
  });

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
    await waitFor(() => expect(opened.callbacks).toHaveLength(1));
    flush(() => opened.callbacks[0]?.onState("live", null));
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
    await waitFor(() => expect(opened.callbacks).toHaveLength(1));
    flush(() => opened.callbacks[0]?.onState("live", null));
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
    await waitFor(() => expect(opened.callbacks).toHaveLength(1));
    flush(() => opened.callbacks[0]?.onState("live", null));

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
