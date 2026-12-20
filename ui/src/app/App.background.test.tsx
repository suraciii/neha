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

// What a Chat at rest shows. A background Subagent must leave all of it alone.
function expectIdle(view: View) {
  expect(view.container.querySelector(".chat__stop")).toBeNull();
  expect(view.container.querySelector(".chat__state")).toBeNull();
  expect(view.container.querySelector(".activity")).toBeNull();
  expect(view.container.querySelector(".composer__queue")).toBeNull();
  expect(view.container.querySelector(".composer__pending")).toBeNull();
}

// A live background Subagent leaves the Chat at rest, but the reader can still
// stop the subtree that keeps it alive.
function expectBackground(view: View) {
  expect(view.container.querySelector(".chat__stop")).not.toBeNull();
  expect(view.container.querySelector(".chat__state")).toBeNull();
  expect(view.container.querySelector(".activity")).toBeNull();
  expect(view.container.querySelector(".composer__queue")).toBeNull();
  expect(view.container.querySelector(".composer__pending")).toBeNull();
}

// A live Subagent Run changes the Chat header without a roster read.
describe("Subagent background", () => {
  it("adds a working Subagent and removes it when the Run ends", async () => {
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
    await waitFor(() => expect(view.container.textContent).toContain("Research · Queued"));
    expectBackground(view);

    emit("neha.run.started", 11, {
      run: "sub1",
      chat,
      bot: "b1",
      command: "sub1",
      message: "m1",
      subagent: "s1",
    });
    // A started event names no title: the page keeps the queued event's one.
    await waitFor(() => expect(view.container.textContent).toContain("Research · Working"));
    expectBackground(view);

    // A second turn queues behind the working one. The line keeps the Run it
    // names and its state: waiting outranks running, and running outranks a
    // newer queued turn.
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
    await waitFor(() => expect(view.container.textContent).toContain("Research · Working"));
    expect(view.container.textContent).not.toContain("Research · Queued");
    expectBackground(view);
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>(".chat__background")!),
    );
    await waitFor(() => {
      const row = document.querySelector(".chat__background-panel [data-subagent='s1']");
      expect(row?.querySelector(".chat__agent-title")?.textContent).toBe("Research");
      // The row names its state; it carries no isolated dot before it.
      expect(row?.querySelector(".chat__agent-status")?.textContent).toBe("Working");
    });

    emit("neha.run.finished", 12, { run: "sub1", status: "succeeded" });
    await waitFor(() => expect(view.container.textContent).not.toContain("Research · Working"));
    expectIdle(view);
  });

  it("keeps an idle Chat idle through a Subagent's approval wait and failed end", async () => {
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
    await waitFor(() => expect(view.container.textContent).toContain("Research · Working"));
    expectBackground(view);

    // The child asks to run a tool. Its Card is the one thing a Subagent may
    // add to the stream; the Chat itself stays idle and offers no Stop.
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
    await waitFor(() => expect(view.container.textContent).toContain("Research · Waiting"));
    expectBackground(view);

    emit("neha.approval.decided", 23, {
      approval: "a-sub",
      run: "sub2",
      allow: true,
      lasting: false,
      user: "u1",
      rule: null,
    });
    await waitFor(() => expect(view.container.textContent).toContain("Research · Working"));
    expectBackground(view);

    // The child fails. Nothing of its failure reaches the Chat: no failed
    // header mark, no failed Activity card, no Composer notice.
    emit("neha.run.finished", 24, { run: "sub2", status: "failed", error: "the tool refused" });
    await waitFor(() => expect(view.container.textContent).not.toContain("Research · Working"));
    expectIdle(view);
  });

  it("keeps a reloaded Chat idle with an active Subagent and clears it on the end", async () => {
    // A Snapshot names a Subagent already working when the page loads.
    space.chats = [
      {
        ...space.chats[0]!,
        background: [
          { subagent: "s3", title: "Reloaded Research", status: "running", run: "sub3" },
        ],
      },
    ];
    const view = await openChat();
    await waitFor(() => expect(view.container.textContent).toContain("Reloaded Research"));
    expectBackground(view);

    // A started event names no title: the page keeps the one the snapshot
    // carried instead of falling back to a bare "Subagent".
    emit("neha.run.started", 31, {
      run: "sub3",
      chat: space.chat.id,
      bot: "b1",
      command: "sub3",
      message: "m1",
      subagent: "s3",
    });
    await waitFor(() =>
      expect(view.container.querySelector(".chat__background-item")?.textContent).toBe(
        "Reloaded Research · Working",
      ),
    );
    expectBackground(view);

    emit("neha.run.finished", 30, { run: "sub3", status: "succeeded" });
    await waitFor(() => expect(view.container.textContent).not.toContain("Reloaded Research"));
    expectIdle(view);
    expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
  });

  it("keeps Stop reachable for a live Subagent after the main Run failed", async () => {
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
    await waitFor(() => expect(view.container.querySelector(".chat__stop")).not.toBeNull());
    space.runs["sub-live"] = { status: "running" };
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__stop")));
    await waitFor(() => expect(space.stoppedRuns).toContain("sub-live"));
  });

  it("keeps a failed Run's card in the stream while a live Subagent keeps Stop", async () => {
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
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream .activity--failed")).toBeTruthy(),
    );
    // The stream shows the failed main Run once; the live strip holds only the
    // work that can still be stopped.
    expect(view.container.querySelectorAll(".activity")).toHaveLength(1);
    expect(view.container.querySelector(".chat__live .activity")).toBeNull();
    expect(view.container.querySelector(".chat__live .chat__jobline--work")).toBeTruthy();
    expect(view.container.querySelector(".chat__live .chat__stop")).toBeTruthy();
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
    const empty = element(view, ".chat__empty");
    expect(empty.querySelector(".chat__empty-avatar .bav")).toBeTruthy();
    expect(empty.querySelector("button")).toBeNull();
    expect(empty.querySelector("h2")).toBeNull();
  });
});
