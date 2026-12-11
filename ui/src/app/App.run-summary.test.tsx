import { fireEvent, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";

import type { Message } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { openChat, record, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function botMessage(overrides: Partial<Message> = {}): Message {
  return {
    id: "m1",
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "Here is the report.",
    file: null,
    at: "2026-01-01T00:00:00.000Z",
    seq: "2",
    run: null,
    runs: [],
    mentions: [],
    all_bots: false,
    ...overrides,
  };
}

describe("the finished Run's folded line and Automation mark", () => {
  it("folds a finished Run's calls under its reply and opens them", async () => {
    space.messages.push(
      botMessage({
        id: "m2",
        seq: "3",
        text: "Done.",
        run: "r1",
        run_summary: {
          run: "r1",
          action_count: 3,
          has_reasoning: false,
          has_details: true,
          actions: [
            { tool: "shell" },
            { tool: "shell" },
            { tool: "write_file", path: "docs/report.md" },
          ],
        },
      }),
    );
    const view = await openChat();

    await waitFor(() =>
      expect(view.container.textContent).toContain("3 actions · Shell command ×2, report.md"),
    );
    const line = view.getByRole("button", { name: /3 actions/ });
    expect(line.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(line);
    await waitFor(() => expect(line.getAttribute("aria-expanded")).toBe("true"));
    expect(view.container.textContent).toContain("docs/report.md");
  });

  it("counts every call while the expanded list stays bounded", async () => {
    space.messages.push(
      botMessage({
        id: "m2",
        seq: "3",
        text: "Done.",
        run: "r1",
        run_summary: {
          run: "r1",
          action_count: 100,
          has_reasoning: false,
          has_details: true,
          actions: Array.from({ length: 24 }, () => ({ tool: "shell" })),
          action_counts: [{ tool: "shell", count: 100 }],
        },
      }),
    );
    const view = await openChat();

    await waitFor(() =>
      expect(view.container.textContent).toContain("100 actions · Shell command ×100"),
    );
    fireEvent.click(view.getByRole("button", { name: /100 actions/ }));
    await waitFor(() => expect(view.container.textContent).toContain("+76 calls"));
  });

  it("keeps an Automation attribution that only a live Message event named", async () => {
    const view = await openChat();
    record(
      "neha.message.added",
      {
        chat: "h1",
        message: "m-live-automation",
        text: "Time to stretch.",
        file: null,
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: null,
        automation: { id: "w1", name: "Stretch break" },
      },
      { kind: "bot", id: "b1" },
    );
    await waitFor(() =>
      expect(
        view.container.querySelector('[data-message="m-live-automation"] .chat__automation')
          ?.textContent,
      ).toContain("Automation · Stretch break"),
    );
  });

  it("marks the Automation a Bot Message recorded", async () => {
    space.messages.push(
      botMessage({
        id: "m2",
        seq: "3",
        text: "Time to stretch.",
        automation: { id: "w1", name: "Stretch break" },
      }),
    );
    const view = await openChat();

    await waitFor(() =>
      expect(view.container.querySelector(".chat__automation")?.textContent).toContain(
        "Automation · Stretch break",
      ),
    );
    // A Message with no recorded Automation carries no mark.
    expect(view.container.querySelectorAll(".chat__automation")).toHaveLength(1);
  });
});
