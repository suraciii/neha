import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { space } from "@/test/fakeSpace";
import { openChat, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// A live Subagent Run changes the Chat header without a roster read.
describe("Subagent background", () => {
  it("adds a working Subagent and removes it when the Run ends", async () => {
    const view = await openChat();
    const chat = space.chat.id;
    space.handlers?.onEvent?.({
      seq: "10",
      kind: "neha.run.queued",
      version: 1,
      at: "2026-01-01T00:00:10.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        run: "sub1",
        chat,
        bot: "b1",
        command: "sub1",
        message: "m1",
        origin: "subagent",
        subagent: "s1",
        subagent_title: "Research",
        subagent_parent: "r1",
        input: "Find X",
      },
    });
    await waitFor(() => expect(view.container.textContent).toContain("Research · Queued"));

    space.handlers?.onEvent?.({
      seq: "11",
      kind: "neha.run.started",
      version: 1,
      at: "2026-01-01T00:00:11.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: {
        run: "sub1",
        chat,
        bot: "b1",
        command: "sub1",
        message: "m1",
        subagent: "s1",
      },
    });
    await waitFor(() => expect(view.container.textContent).toContain("Research · Working"));
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>(".chat__background")!),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".chat__background-panel")?.textContent).toContain(
        "Research · Working",
      ),
    );

    space.handlers?.onEvent?.({
      seq: "12",
      kind: "neha.run.finished",
      version: 1,
      at: "2026-01-01T00:00:12.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      data: { run: "sub1", status: "succeeded" },
    });
    await waitFor(() => expect(view.container.textContent).not.toContain("Research · Working"));
  });
});
