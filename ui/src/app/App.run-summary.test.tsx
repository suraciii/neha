import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import type { Message } from "@/shared/api";
import { runListItem, runTraceResult, space } from "@/test/fakeSpace";
import { element, openChat, record, useView } from "@/test/view";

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
    expect(view.container.querySelector(".chat__run-action")).toBeNull();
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
    // The recovery entry opens the settings home with the instructions editor
    // ready, so the reader lands where the missing words belong.
    await waitFor(() =>
      expect(
        view.baseElement.querySelector<HTMLTextAreaElement>('.bot-panel [name="bot_instructions"]'),
      ).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".bot-settings__name-text")?.textContent).toBe("Quill");
    expect(space.frames.some(({ name }) => name === "bot_update" || name === "bot_create")).toBe(
      false,
    );
  });

  it("opens a finished Run's reader from the side of its reply", async () => {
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
    space.runTraces.r1 = runTraceResult(runListItem({ run: "r1", action_count: 3 }), {
      steps: [
        {
          step: 1,
          omitted_actions: 0,
          actions: [
            {
              action: "a1",
              tool: "shell",
              status: "succeeded",
              summary: "printf hi",
              arguments: { text: '{"command":"printf hi"}', inlined: true, bytes: 22 },
              output: { text: "hi", inlined: true, bytes: 2 },
              truncated: false,
              omitted_bytes: 0,
            },
          ],
        },
      ],
    });
    const view = await openChat();

    const article = element<HTMLElement>(view, '[data-message="m2"]');
    const trigger = within(article).getByRole("button", { name: "Message actions" });
    expect(within(article).getByRole("button", { name: "Copy message" })).toBeTruthy();
    expect(article.textContent).toContain("Done.");
    expect(view.container.textContent).not.toContain("report.md");
    expect(space.frames.some(({ name }) => name === "run_trace")).toBe(false);
    flush(() => fireEvent.click(trigger));
    const entry = await screen.findByRole("menuitem", { name: "View process · 3 actions" });
    flush(() => fireEvent.click(entry));
    const page = await screen.findByRole("dialog", { name: "Work details" });
    await waitFor(() => expect(page.textContent).toContain("Shell command"));
    expect(page.textContent).toContain("printf hi");
    expect(space.frames.some(({ name }) => name === "run_trace")).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("names the Run's whole call count on the reply entry", async () => {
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
    space.runTraces.r1 = runTraceResult(runListItem({ run: "r1", action_count: 100 }));
    const view = await openChat();

    const article = element<HTMLElement>(view, '[data-message="m2"]');
    const trigger = within(article).getByRole("button", { name: "Message actions" });
    flush(() => fireEvent.click(trigger));
    const entry = await screen.findByRole("menuitem", { name: "View process · 100 actions" });
    expect(entry.textContent).toBe("View process · 100 actions");
    flush(() => fireEvent.click(entry));
    const page = await screen.findByRole("dialog", { name: "Work details" });
    await waitFor(() => expect(page.textContent).toContain("Work details"));
    expect(page.querySelector(".chat__run-summary")).toBeNull();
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

  it("opens a failed Run's reader with its failed actions and reason", async () => {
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
    space.runTraces["r-fail"] = runTraceResult(
      runListItem({
        run: "r-fail",
        status: "failed",
        action_count: 3,
        duration_ms: 4_200,
        error: "the Computer could not be started",
      }),
      {
        steps: [
          {
            step: 1,
            omitted_actions: 0,
            actions: [
              {
                action: "a1",
                tool: "shell",
                status: "failed",
                summary: "curl -s https://example.com · exit 1",
                error: "the Computer could not be started",
                arguments: {
                  text: '{"command":"curl -s https://example.com"}',
                  inlined: true,
                  bytes: 40,
                },
                output: { text: "", inlined: true, bytes: 0 },
                truncated: false,
                omitted_bytes: 0,
              },
              {
                action: "a2",
                tool: "shell",
                status: "timed_out",
                summary: "sleep 60",
                error: "command timed out",
                arguments: { text: '{"command":"sleep 60"}', inlined: true, bytes: 20 },
                output: { text: "", inlined: true, bytes: 0 },
                truncated: false,
                omitted_bytes: 0,
              },
            ],
          },
        ],
      },
    );
    const view = await openChat();

    const article = element<HTMLElement>(view, '[data-message="m-failed-actions"]');
    const trigger = within(article).getByRole("button", { name: "Message actions" });
    flush(() => fireEvent.click(trigger));
    const entry = await screen.findByRole("menuitem", { name: "View process · 3 actions" });
    flush(() => fireEvent.click(entry));
    const page = await screen.findByRole("dialog", { name: "Work details" });
    await waitFor(() => expect(page.textContent).toContain("curl -s https://example.com · exit 1"));
    expect(page.textContent).toContain("sleep 60");
    expect(page.textContent).toContain("Timed out");
    expect(page.textContent).toContain("the Computer could not be started");
    expect(page.textContent).toContain("4 s");
    expect(page.querySelector(".chat__run-summary")).toBeNull();
    expect(page.querySelector(".chat__run-summary-details")).toBeNull();
  });
});
