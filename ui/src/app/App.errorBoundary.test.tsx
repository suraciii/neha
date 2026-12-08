// A surface that throws must not take the shell with it: the roster stays
// mounted, the main area shows the neutral failure card, and Retry renders the
// surface again once it can.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Message } from "@/shared/api";
import { setRunDetailsEnabled } from "@/shared/lib/runDetails";
import { runListItem, runTraceResult, space } from "@/test/fakeSpace";
import { button, drain, element, openChat, renderApp, useView } from "@/test/view";

const fault = vi.hoisted(() => ({ boards: false, runReader: false }));

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/pages/chat", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/pages/chat")>();
  return {
    ...actual,
    // A reader that keeps throwing stands for a surface the Close action must
    // dismiss by state, not by rerendering it.
    RunDetailsView: (props: Parameters<typeof actual.RunDetailsView>[0]) => {
      if (fault.runReader) throw new Error("the Run reader failed");
      return actual.RunDetailsView(props);
    },
  };
});

vi.mock("@/pages/boards", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/pages/boards")>();
  return {
    ...actual,
    // The Boards surface is the first thing the main area renders, so a failure
    // here stands for any surface that throws while it renders.
    BoardsPage: (props: Parameters<typeof actual.BoardsPage>[0]) => {
      if (fault.boards) throw new Error("the Boards surface failed");
      return actual.BoardsPage(props);
    },
  };
});

function reply(): Message {
  return {
    id: "m2",
    chat: space.chat.id,
    author: { kind: "bot", id: space.bot.id },
    acting: space.account.id,
    text: "Done.",
    at: "2026-01-01T00:00:01.000Z",
    seq: "2",
    run: "r1",
    file: null,
    run_summary: { run: "r1", action_count: 1, has_reasoning: false, has_details: true },
  };
}

describe("App fault isolation", () => {
  useView();

  afterEach(() => {
    fault.boards = false;
    fault.runReader = false;
    flush(() => setRunDetailsEnabled(false));
  });

  it("keeps the shell mounted when a surface throws and Retry brings it back", async () => {
    fault.boards = true;
    const view = renderApp();
    try {
      await waitFor(() => expect(element(view, ".select-chat")).toBeTruthy());

      // The shell stays the shell: the roster and the account menu it holds.
      expect(view.container.querySelector(".roster")).toBeTruthy();
      expect(view.container.querySelector(".roster__account")).toBeTruthy();
      // The main area shows the neutral card, not the failed surface.
      expect(element(view, ".select-chat").textContent).toContain("This part could not be shown");
      expect(view.container.querySelector("form.composer")).toBeNull();
      expect(button(view, "Retry")).toBeTruthy();
      expect(button(view, "Close")).toBeTruthy();

      // Retry clears the caught error, so the surface renders again.
      fault.boards = false;
      flush(() => fireEvent.click(button(view, "Retry")));
      await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
      expect(view.container.querySelector(".select-chat")).toBeNull();
      expect(view.container.querySelector(".roster")).toBeTruthy();
      await drain();
    } finally {
      fault.boards = false;
    }
  });

  it("closes a persistently failing Run reader instead of reopening it", async () => {
    fault.runReader = true;
    flush(() => setRunDetailsEnabled(true));
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();
    try {
      flush(() => fireEvent.click(element(view, ".chat__run-entry")));
      await waitFor(() =>
        expect(view.container.textContent).toContain("This part could not be shown"),
      );

      flush(() => fireEvent.click(button(view, "Close")));
      // Close returns to the neutral main area. The marker that matters is the
      // failure card, not the empty state, which shares its layout class.
      await waitFor(() =>
        expect(view.container.textContent).not.toContain("This part could not be shown"),
      );
      expect(view.container.querySelector(".run-details")).toBeNull();
      expect(element(view, ".select-chat").textContent).toContain("Select a Chat");
      // The overlay's own state had to clear too: a later tick must not remount
      // the reader the boundary just dismissed.
      await drain();
      expect(view.container.textContent).not.toContain("This part could not be shown");
    } finally {
      fault.runReader = false;
    }
  });
});
