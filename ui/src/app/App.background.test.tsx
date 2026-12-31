import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Chat, EventKind, RecordEvent } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { element, openChat, renderApp, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// One event from a Bot, as the record would send it.
function emit(kind: EventKind, seq: number, data: Record<string, unknown>) {
  space.handlers?.onEvent?.({
    seq: String(seq),
    kind,
    version: 1,
    at: `2026-01-01T00:00:${String(seq).padStart(2, "0")}.000Z`,
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    data,
  } as unknown as RecordEvent);
}

// What a Chat at rest shows. Background work must leave all of it alone.
function expectIdle(view: View) {
  expect(
    view.container.querySelector('header button[aria-label="Stop work in this chat"]'),
  ).toBeNull();
  expect(view.container.querySelector("[data-jobline]")).toBeNull();
  expect(view.container.querySelector('header [role="status"]')).toBeNull();
  expect(view.container.querySelector(".activity")).toBeNull();
  expect(view.container.querySelector(".composer__queue")).toBeNull();
  expect(view.container.querySelector(".composer__pending")).toBeNull();
}

// A live background unit adds one work row with Stop, while the Chat header
// stays at rest and no internal panel or title appears.
function expectBackground(view: View, label = "Working…") {
  const row = view.container.querySelector<HTMLElement>('[data-jobline="work"]');
  expect(row?.textContent).toContain(label);
  expect(row?.querySelector("button")).not.toBeNull();
  expect(
    view.container.querySelector('header button[aria-label="Stop work in this chat"]'),
  ).toBeNull();
  expect(view.container.querySelector('header [role="status"]')).toBeNull();
  expect(view.container.querySelector(".activity")).toBeNull();
  expect(view.container.querySelector(".composer__queue")).toBeNull();
  expect(view.container.querySelector(".composer__pending")).toBeNull();
}

describe("background work", () => {
  it("shows one work row through queued, running, and a second turn, then clears", async () => {
    const view = await openChat();
    const chat = space.chat.id;
    expectIdle(view);
    emit("neha.run.queued", 10, {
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
    });
    await waitFor(() => expectBackground(view, "Queued"));
    expect(view.container.textContent).not.toContain("Research");
    expect(view.container.querySelector(".chat__background")).toBeNull();

    emit("neha.run.started", 11, {
      run: "sub1",
      chat,
      bot: "b1",
      command: "sub1",
      message: "m1",
      subagent: "s1",
    });
    await waitFor(() => expectBackground(view, "Working…"));

    // A second turn queues behind the working one: running still wins.
    emit("neha.run.queued", 13, {
      run: "sub1b",
      chat,
      bot: "b1",
      command: "sub1b",
      message: "m1",
      origin: "subagent",
      subagent: "s1",
      subagent_title: "Research",
      subagent_parent: "r1",
      input: "Find X again",
    });
    await waitFor(() => expectBackground(view, "Working…"));
    expect(view.container.textContent).not.toContain("Queued");

    emit("neha.run.finished", 12, { run: "sub1", status: "succeeded" });
    await waitFor(() => expectIdle(view));
  });

  it("keeps an idle Chat idle through a background approval wait and failed end", async () => {
    const view = await openChat();
    const chat = space.chat.id;
    expectIdle(view);

    emit("neha.run.queued", 20, {
      run: "sub2",
      chat,
      bot: "b1",
      command: "sub2",
      message: "m1",
      origin: "subagent",
      subagent: "s2",
      subagent_title: "Research",
      subagent_parent: "r1",
      input: "Find Y",
    });
    emit("neha.run.started", 21, {
      run: "sub2",
      chat,
      bot: "b1",
      command: "sub2",
      message: "m1",
      subagent: "s2",
    });
    await waitFor(() => expectBackground(view, "Working…"));

    // The child asks to run a tool. Its Card is the one thing it may add to
    // the stream; the work row becomes the gray approval jump.
    emit("neha.approval.requested", 22, {
      approval: "a-sub",
      run: "sub2",
      bot: "b1",
      computer: "p1",
      chat,
      acting: "u1",
      action: "act-sub",
      index: 0,
      step: 1,
      call: "call-sub",
      tool: "shell",
      arguments: { command: "ls" },
      summary: "shell: ls",
      reason: "first_use_local",
    });
    await waitFor(() => expect(view.container.querySelector(".approval")).toBeTruthy());
    const row = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-jobline="wait"]');
      if (!found) throw new Error("no approval work row");
      return found;
    });
    expect(row.textContent).toContain("Approval needed");
    expect(row.querySelector("button")).toBeTruthy();
    expect(
      view.container.querySelector('header button[aria-label="Stop work in this chat"]'),
    ).toBeNull();

    emit("neha.approval.decided", 23, {
      approval: "a-sub",
      run: "sub2",
      allow: true,
      lasting: false,
      user: "u1",
      rule: null,
    });
    await waitFor(() => expectBackground(view, "Working…"));

    // The child fails. Nothing of its failure reaches the Chat: no failed
    // header mark, no failed Activity card, no Composer notice.
    emit("neha.run.finished", 24, { run: "sub2", status: "failed", error: "the tool refused" });
    await waitFor(() => expectIdle(view));
  });

  it("keeps a reloaded Chat idle with active background work and clears it on the end", async () => {
    // A Snapshot names background work already running when the page loads.
    space.chats = [
      {
        ...space.chats[0]!,
        background: [
          { subagent: "s3", title: "Reloaded Research", status: "running", run: "sub3" },
        ],
      },
    ];
    const view = await openChat();
    await waitFor(() => expectBackground(view, "Working…"));
    expect(view.container.textContent).not.toContain("Reloaded Research");

    emit("neha.run.started", 31, {
      run: "sub3",
      chat: space.chat.id,
      bot: "b1",
      command: "sub3",
      message: "m1",
      subagent: "s3",
    });
    await waitFor(() => expectBackground(view, "Working…"));

    emit("neha.run.finished", 30, { run: "sub3", status: "succeeded" });
    await waitFor(() => expectIdle(view));
    expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
  });

  it("stops a live background unit from the work row after the main Run failed", async () => {
    space.statuses["h1"] = "failed";
    const view = await openChat();
    const chat = space.chat.id;
    emit("neha.run.queued", 41, {
      run: "sub-live",
      chat,
      bot: "b1",
      command: "sub-live",
      message: "m1",
      origin: "subagent",
      subagent: "s-live",
      subagent_title: "Research",
      subagent_parent: "r-main",
      input: "Find X",
    });
    emit("neha.run.started", 42, {
      run: "sub-live",
      chat,
      bot: "b1",
      command: "sub-live",
      message: "m1",
      subagent: "s-live",
    });
    await waitFor(() => {
      const row = view.container.querySelector<HTMLElement>('[data-jobline="work"]');
      expect(row?.textContent).toContain("Working…");
      expect(row?.querySelector("button")).not.toBeNull();
    });
    space.runs["sub-live"] = { status: "running" };
    space.chats = [
      {
        ...space.chats[0]!,
        background: [
          {
            subagent: "s-live",
            title: "Research",
            status: "running",
            run: "sub-live",
            can_stop: true,
          },
        ],
      },
    ];
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__job-stop")));
    await waitFor(() => expect(space.stoppedSubagents).toContain("s-live"));
    expect(space.stoppedRuns).not.toContain("sub-live");
  });

  it("keeps a failed Run's card in the stream while live background work keeps Stop", async () => {
    space.statuses["h1"] = "failed";
    space.activeRuns["h1"] = null;
    space.chats = [
      {
        ...space.chats[0]!,
        status: "failed",
        active_run: null,
        background: [
          {
            subagent: "s-live",
            title: "Research",
            status: "running",
            run: "sub-live",
            can_stop: true,
          },
        ],
      } as Chat,
    ];
    space.messages.push(
      {
        id: "m1",
        chat: "h1",
        author: { kind: "user", id: "u1" },
        acting: null,
        text: "please work",
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: "r-main",
        file: null,
      },
      {
        id: "m2",
        chat: "h1",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        text: "I could not answer: the Provider cut the reply at its output limit",
        at: "2026-01-01T00:00:01.000Z",
        seq: "2",
        run: "r-main",
        file: null,
      },
    );
    space.runs["r-main"] = {
      status: "failed",
      error: "I could not answer: the Provider cut the reply at its output limit",
      steps: [{ index: 1, tool_calls: 0 }],
      actions: [{ id: "act1", step: 1, tool: "shell", status: "failed", error: "boom" }],
    };

    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector('[data-run="r-main"]')).toBeTruthy());
    // The stream shows the failed main Run once; the live strip holds only the
    // work that can still be stopped.
    expect(view.container.querySelectorAll("[data-run]")).toHaveLength(1);
    expect(view.container.querySelector('[data-jobline="work"] [data-run]')).toBeNull();
    expect(view.container.querySelector('[data-jobline="work"]')).toBeTruthy();
    expect(view.container.querySelector('[data-jobline="work"] button')).toBeTruthy();
  });

  it("returns focus to the composer when the work row ends without clearing the draft", async () => {
    const view = await openChat();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Keep this draft" } }));
    emit("neha.run.queued", 50, {
      run: "sub-focus",
      chat: space.chat.id,
      bot: "b1",
      command: "sub-focus",
      message: "m1",
      origin: "subagent",
      subagent: "s-focus",
      subagent_title: "Research",
      subagent_parent: "r1",
      input: "Find X",
    });
    emit("neha.run.started", 51, {
      run: "sub-focus",
      chat: space.chat.id,
      bot: "b1",
      command: "sub-focus",
      message: "m1",
      subagent: "s-focus",
    });
    await waitFor(() => expectBackground(view, "Working…"));
    const stop = element<HTMLButtonElement>(view, '[data-jobline="work"] button');
    stop.focus();
    expect(document.activeElement).toBe(stop);

    emit("neha.run.finished", 52, { run: "sub-focus", status: "succeeded" });
    await waitFor(() => expect(view.container.querySelector("[data-chat-live]")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(input.value).toBe("Keep this draft");
  });

  it("does not move focus to the composer when the work row ends in reading state", async () => {
    const view = await openChat();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    (document.activeElement as HTMLElement | null)?.blur();
    expect(document.activeElement).toBe(document.body);
    emit("neha.run.queued", 60, {
      run: "sub-reading",
      chat: space.chat.id,
      bot: "b1",
      command: "sub-reading",
      message: "m1",
      origin: "subagent",
      subagent: "s-reading",
      subagent_title: "Research",
      subagent_parent: "r1",
      input: "Find X",
    });
    emit("neha.run.started", 61, {
      run: "sub-reading",
      chat: space.chat.id,
      bot: "b1",
      command: "sub-reading",
      message: "m1",
      subagent: "s-reading",
    });
    await waitFor(() => expectBackground(view, "Working…"));
    expect(document.activeElement).toBe(document.body);

    emit("neha.run.finished", 62, { run: "sub-reading", status: "succeeded" });
    await waitFor(() => expect(view.container.querySelector("[data-chat-live]")).toBeNull());
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(document.activeElement).toBe(document.body);
    expect(input.value).toBe("");
  });
});

// A Chat whose Bot the reader can no longer use keeps its history and its
// picture, but it offers no composer and no prompt to start a Message.
describe("an unavailable Chat with no Messages", () => {
  it("does not invite a Message the Chat cannot send", async () => {
    space.bot.owner = "u2";
    const view = renderApp();
    await waitFor(() => expect(element(view, ".chat__unavailable")).toBeTruthy());
    expect(view.container.querySelector("form.composer")).toBeNull();
    const empty = await waitFor(() => element(view, ".chat__empty"));
    expect(empty.querySelector(".chat__empty-avatar .bav")).toBeTruthy();
    expect(empty.querySelector("button")).toBeNull();
    expect(empty.querySelector("h2")).toBeNull();
  });
});
