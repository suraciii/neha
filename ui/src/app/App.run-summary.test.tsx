import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Message } from "@/shared/api";
import { setRunDetailsEnabled } from "@/shared/lib/runDetails";
import { runListItem, runTraceResult, space } from "@/test/fakeSpace";
import { openChat, record, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();
afterEach(() => setRunDetailsEnabled(false));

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

describe("the finished Run's action count and Automation mark", () => {
  it("opens a created Bot by its current identity without a trace, even with no external calls", async () => {
    space.chats = [space.chat, space.otherChat];
    space.messages.push(
      botMessage({
        text: "Created the original name.",
        run: "r1",
        run_summary: {
          run: "r1",
          action_count: 0,
          has_reasoning: false,
          has_details: false,
          created_bots: [
            { bot: "no-longer-visible", instructions_failed: false },
            { bot: space.otherBot.id, instructions_failed: false },
          ],
        },
      }),
    );
    const view = await openChat();
    const link = await view.findByRole("button", { name: "Open Chat with Quill" });
    expect(view.container.querySelectorAll(".created-bot")).toHaveLength(1);
    expect(view.container.querySelector(".chat__run-summary-line")).toBeNull();
    flush(() => fireEvent.click(link));
    await waitFor(() =>
      expect(view.container.querySelector(".chat__name-text")?.textContent).toBe("Quill"),
    );
    expect(space.frames.some(({ name }) => name === "run_trace" || name === "bot_create")).toBe(
      false,
    );
  });

  it("offers instruction recovery on the created Bot without repeating creation or writing settings", async () => {
    space.chats = [space.chat, space.otherChat];
    space.messages.push(
      botMessage({
        run: "r2",
        run_summary: {
          run: "r2",
          action_count: 0,
          has_reasoning: false,
          has_details: false,
          created_bots: [{ bot: space.otherBot.id, instructions_failed: true }],
        },
      }),
    );
    const view = await openChat();
    const setup = await view.findByRole("button", { name: "Set working instructions for Quill" });
    expect(view.getByRole("button", { name: "Open Chat with Quill" })).toBeTruthy();
    flush(() => fireEvent.click(setup));
    await waitFor(() =>
      expect(
        view.baseElement.querySelector<HTMLInputElement>('.bot-panel [name="bot_name"]')?.value,
      ).toBe("Quill"),
    );
    expect(space.frames.some(({ name }) => name === "bot_update" || name === "bot_create")).toBe(
      false,
    );
  });

  it("opens a finished Run's actions from the side of its reply, without a trace read", async () => {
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

    const line = await view.findByRole("button", { name: "Run details · 3 actions" });
    const row = line.closest(".chat__bubble-row");
    expect(row?.querySelector(".chat__bubble")?.textContent).toBe("Done.");
    expect(row?.querySelector(".chat__copy")).toBeTruthy();
    expect(view.container.textContent).not.toContain("report.md");
    fireEvent.click(line);
    const page = await view.findByRole("dialog", { name: "Run details" });
    expect(page.textContent).toContain("Shell command ×2, report.md");
    expect(page.textContent).toContain("docs/report.md");
    expect(space.frames.some(({ name }) => name === "run_trace")).toBe(false);
    fireEvent.click(view.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(document.activeElement).toBe(line));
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

    const line = await view.findByRole("button", { name: "Run details · 100 actions" });
    fireEvent.click(line);
    await waitFor(() => expect(view.container.textContent).toContain("+76 calls"));
    expect(view.getByRole("dialog").textContent).toContain("Shell command ×100");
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

  it("shows failure count, duration, command summary, status, and error on a finished Run", async () => {
    space.messages.push(
      botMessage({
        id: "m-failed-actions",
        seq: "4",
        text: "I could not reach my Computer.",
        run: "r-fail",
        run_summary: {
          run: "r-fail",
          action_count: 3,
          failed_count: 2,
          duration_ms: 4_200,
          has_reasoning: false,
          has_details: true,
          actions: [
            {
              tool: "shell",
              status: "succeeded",
              summary: "uname -a",
            },
            {
              tool: "shell",
              status: "failed",
              summary: "curl -s https://example.com · exit 1",
              error: "the Computer could not be started",
            },
            {
              tool: "shell",
              status: "timed_out",
              summary: "sleep 60",
              error: "command timed out",
            },
          ],
          action_counts: [{ tool: "shell", count: 3 }],
        },
      }),
    );
    const view = await openChat();

    const line = await view.findByRole("button", { name: /3 actions.*2 failed.*4 s/ });
    fireEvent.click(line);
    const page = await view.findByRole("dialog", { name: "Run details" });
    expect(page.querySelector(".chat__run-summary-failed")?.textContent).toContain("2 failed");
    expect(page.querySelector(".chat__run-summary-duration")?.textContent).toBe("4 s");
    expect(view.container.textContent).toContain("uname -a");
    expect(view.container.textContent).toContain("curl -s https://example.com · exit 1");
    expect(view.container.textContent).toContain("the Computer could not be started");
    expect(view.container.textContent).toContain("Timed out");
    expect(view.container.textContent).toContain("command timed out");
    // The default client keeps the Run details button hidden and sends no trace reads.
    expect(view.container.querySelector(".chat__run-summary-details")).toBeNull();
    expect(space.frames.some((frame) => frame.name === "run_trace")).toBe(false);

    // When Run details is enabled, expanding the summary exposes View details
    // and opens the full trace reader on demand.
    space.runTraces["r-fail"] = runTraceResult(runListItem({ run: "r-fail" }));
    flush(() => setRunDetailsEnabled(true));
    const details = await waitFor(() => {
      const button = view.container.querySelector<HTMLButtonElement>(".chat__run-summary-details");
      expect(button).not.toBeNull();
      return button as HTMLButtonElement;
    });
    flush(() => fireEvent.click(details));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
  });
});
