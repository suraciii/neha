// A surface that throws must not take the shell with it: the roster stays
// mounted, the main area shows the neutral failure card, and Retry renders the
// surface again once it can.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { button, drain, element, renderApp, useView } from "@/test/view";

const fault = vi.hoisted(() => ({ boards: false }));

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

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

describe("App fault isolation", () => {
  useView();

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
});
