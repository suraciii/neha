// The screen panel's code is a separate chunk. A failed chunk fetch must become
// a Screen error with a retry, not a reactive halt that leaves "Starting" on
// screen forever.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";

import { space } from "@/test/fakeSpace";
import { element, openChat, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/pages/chat/ui/ScreenPanel", () => {
  throw new Error("the screen chunk failed");
});

useView();

describe("a failed screen chunk", () => {
  it("offers a retry instead of halting on the loading fallback", async () => {
    space.bot.computer = "p5";
    const view = await openChat();

    fireEvent.click(element(view, ".chat__screen"));

    await waitFor(() => {
      expect(view.container.querySelector(".screen__retry")).toBeTruthy();
    });
    // A failed ES module stays rejected in this document's module map; the
    // explicit recovery is a full document reload.
    expect(element(view, ".screen__retry").getAttribute("href")).toBe("/");
    expect(view.container.querySelector(".screen__note")?.textContent).toContain(
      "The screen could not be shown.",
    );
  });
});
