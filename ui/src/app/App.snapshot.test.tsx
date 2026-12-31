// What the page shows when a Chat opens on a Space that already knows how it
// stands: the Run it works on, the state its header marks, and what never
// belongs to the attention list.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Approval } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import {
  drain,
  element,
  openChat,
  record,
  renderApp,
  rosterRow,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// A request the User sent, with the Run it started.
function request(id: string, run: string, text: string, chatId = "h1") {
  return {
    id,
    chat: chatId,
    author: { kind: "user" as const, id: "u1" },
    acting: null,
    text,
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run,
    file: null,
  };
}

// An approval that waits for this User, with the Run that asked for it.
function approval(id: string, run: string, tool = "shell"): Approval {
  return {
    approval: id,
    run,
    bot: "b1",
    chat: "h1",
    action: `act-${id}`,
    step: 1,
    tool,
    summary: `${tool} the thing`,
    reason: "first_use_local",
  };
}

// Presses the button the User presses, by what it says.
function press(view: View, label: string) {
  const button = Array.from(view.container.querySelectorAll("button")).find(
    (candidate) => candidate.textContent === label,
  );
  if (!button) throw new Error(`no ${label} button in the view`);
  fireEvent.click(button);
}

// Types into the composer and sends what it holds.
function send(view: View, text: string) {
  flush(() =>
    fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), { target: { value: text } }),
  );
  fireEvent.submit(element(view, "form.composer"));
}

// What the composer says about the place its Run holds.
function queueText(view: View): string | undefined {
  return view.container.querySelector(".composer__queue")?.textContent ?? undefined;
}

// What each Bot's row says about its Chat's state.
function badges(view: View): string[] {
  return Array.from(view.container.querySelectorAll(".roster__state")).map(
    (state) => state.textContent ?? "",
  );
}

describe("App with a Chat the Space already knows", () => {
  it("renders a Bot reply as Markdown and its User request literally", async () => {
    space.messages.push(request("m1", "r1", "**keep literal**"));
    space.messages.push({
      id: "m2",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: null,
      text: "# Answer\n\n- one\n\n`code`",
      at: "2026-01-01T00:00:01.000Z",
      seq: "2",
      run: "r1",
      file: null,
    });
    const view = await openChat();

    const user = element<HTMLElement>(view, '[data-message="m1"] .chat__text');
    expect(user.querySelector("strong")).toBeNull();
    expect(user.textContent).toContain("**keep literal**");

    const bot = element<HTMLElement>(view, '[data-message="m2"] .chat__text');
    expect(bot.querySelector("h2")?.textContent).toBe("Answer");
    expect(bot.querySelector("li")?.textContent).toContain("one");
    expect(bot.querySelector(".md-inline-code")?.textContent).toBe("code");
  });

  it("marks a failed Chat in its header before any event lands", async () => {
    space.messages.push(request("m1", "r1", "please work"));
    space.messages.push({
      id: "m2",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "I could not finish this.",
      at: "2026-01-01T00:00:01.000Z",
      seq: "2",
      run: "r1",
      file: null,
    });
    // The Space says the Chat's latest Run failed and follows no Run now.
    space.statuses["h1"] = "failed";
    space.runs["r1"] = { status: "failed" };
    const view = await openChat();

    expect(element(view, ".chat__state--failed").textContent).toBe("Failed");
    expect(view.container.querySelector(".chat__state--working")).toBeNull();
    expect(view.queryByRole("button", { name: "Approval needed" })).toBeNull();
    // The composer takes a new Message: the Run is over.
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
    expect(badges(view)).toEqual([]);

    // Opening it again keeps the mark: the Space still says so.
    fireEvent.click(element(view, ".roster__item:nth-of-type(1) .roster__row"));
    await waitFor(() => expect(element(view, ".chat__state--failed").textContent).toBe("Failed"));
  });

  it("follows the Run the Chat works on, not the newest one it holds", async () => {
    space.chats = [space.chat, space.otherChat];
    space.otherMessages.push(request("m1", "r1", "first request", "h2"));
    space.otherMessages.push(request("m2", "r2", "second request", "h2"));
    // r1 waits for an approval while r2 already works: the Space says the Chat
    // follows r1, the waiting one.
    space.statuses["h2"] = "waiting";
    space.activeRuns["h2"] = "r1";
    space.runs["r1"] = { status: "waiting", approval: "a1" };
    space.runs["r2"] = { status: "running" };
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: "b2",
      chat: "h2",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
    });
    const view = await openChat();

    // The page opens h2 and asks about r1, never about the running r2.
    fireEvent.click(element(view, ".roster__item:nth-of-type(2) .roster__row"));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    await waitFor(() => expect(space.runShows).toContain("r1"));
    expect(space.runShows).not.toContain("r2");
    // The header marks the wait, not the later Run's work.
    await waitFor(() => expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy());
    expect(view.container.querySelector(".chat__state--working")).toBeNull();
    expect(badges(view)).toContain("Waiting on you: Shell command · printf hi > a.txt");
  });

  it("keeps one Chat's wait while another Chat's Run works", async () => {
    space.chats = [space.chat, space.otherChat];
    space.statuses["h1"] = "waiting";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "waiting", approval: "a1" };
    space.statuses["h2"] = "working";
    space.activeRuns["h2"] = "r2";
    space.runs["r2"] = { status: "running" };
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
    });
    const view = await openChat();

    // Both Chats are marked, each with what it does.
    expect(badges(view)).toEqual(["Waiting on you: Shell command · printf hi > a.txt", "Working"]);
    expect(element(view, ".roster__state").textContent).toBe(
      "Waiting on you: Shell command · printf hi > a.txt",
    );
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    // The page follows the waiting Run of the Chat on screen.
    await waitFor(() => expect(space.runShows).toContain("r1"));
    expect(space.runShows).not.toContain("r2");
  });

  it("leaves a Computer that is offline out of the attention list", async () => {
    space.chats = [space.chat, space.otherChat];
    space.computer.online = false;
    space.statuses["h2"] = "working";
    space.activeRuns["h2"] = "r2";
    space.runs["r2"] = { status: "running" };
    const view = await openChat();

    // A Run that works needs no answer, whatever its Computer is doing.
    expect(view.container.querySelector(".attention")).toBeNull();
    expect(badges(view)).toEqual(["Working"]);
    // The header carries the Bot's identity alone; the Computer's state lives
    // in the Bot's details panel and the Computer panel.
    expect(view.container.querySelector(".chat__sub")).toBeNull();
  });

  it("leaves a failed Run out of the attention list", async () => {
    space.chats = [space.chat, space.otherChat];
    space.statuses["h2"] = "failed";
    space.runs["r2"] = { status: "failed" };
    const view = await openChat();

    // A Run that failed asks for nothing, so nothing waits for the User.
    expect(view.container.querySelector(".attention")).toBeNull();
    expect(view.container.querySelector(".roster__state--waiting")).toBeNull();
  });

  it("marks a waiting Chat in its header on a cold open", async () => {
    space.statuses["h1"] = "waiting";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "waiting", approval: "a1" };
    space.messages.push(request("m1", "r1", "please work"));
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
    });
    const view = await openChat();

    // The header names the wait, and the approval card is in the stream.
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    await waitFor(() => expect(view.container.querySelector('[data-approval="a1"]')).toBeTruthy());
    expect(element(view, ".roster__state").textContent).toBe(
      "Waiting on you: Shell command · printf hi > a.txt",
    );
    await drain();
    expect(badges(view)).toEqual(["Waiting on you: Shell command · printf hi > a.txt"]);
  });

  it("keeps the waiting Run's wait when a later Run of the same Chat ends", async () => {
    // Two requests in the Chat: r1 waits for an approval, and r2 queues behind
    // it. The Space names r1 as the Run the Chat follows.
    space.messages.push(request("m1", "r1", "first request"));
    space.messages.push(request("m2", "r2", "second request"));
    space.statuses["h1"] = "waiting";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "waiting", approval: "a1" };
    space.runs["r2"] = { status: "queued", position: 2 };
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
    });
    const view = await openChat();

    // The page starts from what the Space said, without any event landing.
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    expect(badges(view)).toEqual(["Waiting on you: Shell command · printf hi > a.txt"]);
    expect(element(view, ".roster__state").textContent).toBe(
      "Waiting on you: Shell command · printf hi > a.txt",
    );
    expect(view.container.querySelector('[data-approval="a1"]')).toBeTruthy();

    // The later Run leaves the queue, and then finishes, while r1 still waits.
    record("neha.run.started", { chat: "h1", run: "r2", bot: "b1", command: "c2", message: "m2" });
    await waitFor(() => expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy());
    record("neha.run.finished", {
      run: "r2",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await drain();

    // r1 is still the Run the Chat waits on, and its approval still waits.
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    expect(view.container.querySelector(".chat__state--working")).toBeNull();
    expect(view.container.querySelector('[data-approval="a1"]')).toBeTruthy();
    expect(element(view, ".roster__state").textContent).toBe(
      "Waiting on you: Shell command · printf hi > a.txt",
    );
  });

  it("keeps a failed Chat failed when the Space follows no Run", async () => {
    // r1 waits for an approval while r2, asked later, already answered. The
    // User turns r1 down: the Chat's latest Run failed, and the Space follows
    // no Run now, so r2 is only history in the record.
    space.messages.push(request("m1", "r1", "first ask"));
    space.messages.push(request("m2", "r2", "second ask"));
    space.messages.push({
      id: "m3",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "the second ask is done",
      at: "2026-01-01T00:00:02.000Z",
      seq: "3",
      run: "r2",
      file: null,
    });
    // The Space writes what the Run it turned down has to say, with the Run
    // that said it. It lands after r2's reply: r2 answered first.
    space.messages.push({
      id: "m4",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "the Provider refused the command",
      at: "2026-01-01T00:00:03.000Z",
      seq: "4",
      run: "r1",
      file: null,
    });
    space.statuses["h1"] = "failed";
    space.activeRuns["h1"] = null;
    space.runs["r1"] = {
      status: "failed",
      steps: [],
      actions: [],
      error: "the Provider refused the command",
    };
    space.runs["r2"] = { status: "succeeded", steps: [{ index: 1, tool_calls: 1 }] };
    const view = await openChat();

    // The header keeps the Space's word: the answer about r2, the newest
    // request in the record, must not turn the failed Chat idle.
    expect(element(view, ".chat__state--failed").textContent).toBe("Failed");
    expect(view.container.querySelector(".chat__state--working")).toBeNull();
    // The card names the Run that failed, with the reason the Run gave: the
    // last reply in the record carries r1, not the newest request.
    await waitFor(() =>
      expect(element(view, ".activity__reason").textContent).toContain(
        "the Provider refused the command",
      ),
    );
    // That Run is over, so the composer takes a new Message.
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
    expect(badges(view)).toEqual([]);

    // A refresh reads the same answer: the Space still says so.
    space.resume([]);
    await drain();
    expect(element(view, ".chat__state--failed").textContent).toBe("Failed");
    expect(element(view, ".activity__reason").textContent).toContain(
      "the Provider refused the command",
    );
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
  });

  it("follows the Run the Space names when the Run it followed ends", async () => {
    // r1 waits for an approval, r2 works, r3 queues behind it. The Space names
    // r1 as the Run the Chat follows.
    space.messages.push(request("m1", "r1", "first request"));
    space.messages.push(request("m2", "r2", "second request"));
    space.messages.push(request("m3", "r3", "third request"));
    space.statuses["h1"] = "waiting";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "waiting", approval: "a1" };
    space.runs["r2"] = { status: "running", steps: [{ index: 1, tool_calls: 1 }] };
    space.runs["r3"] = { status: "queued", position: 1 };
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
    });
    const view = await openChat();

    // The page follows the Run the Space named: its wait is on screen.
    await waitFor(() => expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy());
    expect(badges(view)).toEqual(["Waiting on you: Shell command · printf hi > a.txt"]);
    // A calibration reads the Space's word about the Chat: it asks about r1,
    // the Run the Space names, and puts the Run in the page's own projection.
    space.resume([]);
    await waitFor(() => expect(space.runShows).toEqual(["r1", "r1"]));

    // The read a calibration asks about r1 stays open: its answer comes late,
    // after the page moved on to the Run the Space names.
    space.holdRunShow("r1");
    space.resume([]);
    await waitFor(() => expect(space.runShows).toEqual(["r1", "r1", "r1"]));

    // r1 ends, and the Space now says the Chat works on r2. The User let r1
    // work, so the Space no longer lists its approval.
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r2";
    space.runs["r1"] = { status: "succeeded", steps: [] };
    space.approvals = space.approvals.filter((known) => known.approval !== "a1");
    record("neha.run.finished", {
      run: "r1",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });

    // The page follows r2: the Run that works, not the one queued behind it.
    space.releaseRunShow("r1");
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    await waitFor(() => expect(element(view, ".activity__title").textContent).toBe("Thinking…"));
    await waitFor(() => expect(space.runShows).toContain("r2"));
    expect(space.runShows).not.toContain("r3");
    expect(view.container.querySelector(".composer__queue")).toBeNull();
    expect(view.container.querySelector('[data-approval="a1"]')).toBeNull();

    // The events of the Run the page follows show on its card.
    record("neha.action.started", { run: "r2", step: 1, action: "a9", tool: "read_file" });
    await waitFor(() => expect(element(view, ".activity__title").textContent).toBe("Read file…"));
    // The events of the Run queued behind it do not.
    record("neha.action.started", { run: "r3", step: 1, action: "a8", tool: "list_dir" });
    expect(element(view, ".activity__title").textContent).toBe("Read file…");

    // The late answer about r1 did not take the page back to its wait.
    await drain();
    expect(element(view, ".activity__title").textContent).toBe("Read file…");
    expect(view.container.querySelector(".chat__state--failed")).toBeNull();
    expect(view.queryByRole("button", { name: "Approval needed" })).toBeNull();
  });

  it("follows the Run the Space names when the page followed another", async () => {
    // Two Runs wait for an approval each. The User lets the first one work
    // while the page is away, and the Space follows the second now.
    space.messages.push(request("m1", "r1", "first ask"));
    space.messages.push(request("m2", "r2", "second ask"));
    space.statuses["h1"] = "waiting";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "waiting", approval: "a1" };
    space.runs["r2"] = { status: "waiting", approval: "a2" };
    space.approvals.push(approval("a1", "r1"));
    space.approvals.push(approval("a2", "r2", "read_file"));
    const view = await openChat();

    // The page follows the Run the Space named, and waits on its approval.
    await waitFor(() =>
      expect(view.getByRole("button", { name: "2 waiting for you" })).toBeTruthy(),
    );
    space.resume([]);
    await waitFor(() => expect(space.runShows).toEqual(["r1", "r1"]));

    // While the page was away the User let r1 work: the Space no longer lists
    // its approval, and it follows r2 now.
    space.activeRuns["h1"] = "r2";
    space.runs["r1"] = { status: "running", steps: [{ index: 1, tool_calls: 1 }] };
    space.approvals = space.approvals.filter((known) => known.approval !== "a1");

    // A reconnect reads the Space's word: the page follows the Run it names.
    space.resume([]);
    await waitFor(() => expect(space.runShows).toContain("r2"));
    // r1 still works, and its events land on the page: they belong to a Run the
    // page no longer follows, so they do not fill the Chat's card.
    record("neha.action.started", { run: "r1", step: 1, action: "a9", tool: "write_file" });
    await drain();
    expect(view.container.querySelector(".activity")).toBeNull();
    // The Chat waits on r2: its approval is the one that asks.
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    expect(view.container.querySelector('[data-approval="a1"]')).toBeNull();
    expect(view.container.querySelector('[data-approval="a2"]')).toBeTruthy();

    // r1 ends while the page waits on r2: the wait does not move.
    record("neha.run.finished", {
      run: "r1",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await drain();
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    expect(view.container.querySelector(".activity")).toBeNull();
    expect(view.container.querySelector('[data-approval="a2"]')).toBeTruthy();
  });

  it("keeps the composer closed while a Run the page no longer follows works", async () => {
    // r1 was let work while the page was away, and the Space follows r2 now,
    // which waits for an approval.
    space.messages.push(request("m1", "r1", "first ask"));
    space.messages.push(request("m2", "r2", "second ask"));
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "running", steps: [{ index: 1, tool_calls: 1 }] };
    const view = await openChat();

    // The page follows r1, the Run the Space named.
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    space.resume([]);
    await waitFor(() => expect(space.runShows).toEqual(["r1", "r1"]));

    // The Space follows r2 now, and r2 waits for an approval.
    space.activeRuns["h1"] = "r2";
    space.statuses["h1"] = "waiting";
    space.runs["r2"] = { status: "waiting", approval: "a2" };
    space.approvals.push(approval("a2", "r2", "read_file"));
    space.resume([]);
    await waitFor(() => expect(space.runShows).toContain("r2"));

    // r1 still works, so the Chat is busy. Its composer stays live: a Message
    // sent now queues behind a Run.
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);

    // The User turns r2 down; its Run continues, then fails for its own
    // reason while r1 still works: the failure must not close the composer,
    // and the Chat does not read as failed.
    press(view, "Deny");
    await waitFor(() => expect(element(view, ".approval").textContent).toContain("Action denied"));
    record("neha.run.finished", {
      run: "r2",
      status: "failed",
      reply: null,
      usage: null,
      error: "the User turned this down",
    });
    await drain();
    expect(view.container.querySelector(".chat__state--failed")).toBeNull();
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);

    // r1 ends: the Chat is free, and the composer says nothing about a Run.
    record("neha.run.finished", {
      run: "r1",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await drain();
    expect(view.container.querySelector(".chat__state--failed")).toBeNull();
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
  });

  it("drops a read the page sent before the Space named another Run", async () => {
    // The read about r1 is still on its way when the Space names r2.
    space.messages.push(request("m1", "r1", "first ask"));
    space.messages.push(request("m2", "r2", "second ask"));
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = {
      status: "running",
      steps: [{ index: 1, tool_calls: 1 }],
      actions: [{ id: "a9", step: 1, tool: "write_file", status: "succeeded" }],
    };
    space.runs["r2"] = { status: "running", steps: [] };
    space.holdRunShow("r1");
    const view = await openChat({ settled: false });
    await waitFor(() => expect(space.runShows).toContain("r1"));
    const initialReads = space.runShows.length;

    // The Space follows r2 now: the page expects r2, and the read it sent about
    // r1 is still on its way.
    space.activeRuns["h1"] = "r2";
    space.holdRunShow("r2");
    space.resume([]);
    await waitFor(() => expect(space.runShows.filter((run) => run === "r2")).toHaveLength(1));
    expect(space.runShows.slice(initialReads)).toEqual(["r2"]);

    // Both answers land: the late one about r1 does not fill the card, and the
    // Run it described does not become the one the page follows.
    expect(view.container.querySelector(".chat__loading")).toBeNull();
    expect(view.container.querySelector(".chat__stream")?.textContent).toContain("first ask");
    space.releaseRunShow("r1");
    await drain();
    expect(view.container.querySelector(".activity")).toBeNull();
    space.releaseRunShow("r2");
    await waitFor(() => expect(element(view, ".activity__title").textContent).toBe("Thinking…"));
    expect(view.container.querySelector(".activity button")).toBeNull();
  });

  it("reads the same Run again when the reader returns to its Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    space.messages.push(request("m1", "r1", "please work"));
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = { status: "running", steps: [] };
    space.holdRunShow("r1");
    const view = await openChat({ settled: false });
    await waitFor(() => expect(space.runShows).toEqual(["r1"]));

    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(space.runShows.filter((run) => run === "r1")).toHaveLength(2));

    space.releaseRunShow("r1");
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
  });

  it("does not wait for a superseded Run before revealing the current one", async () => {
    space.messages.push(request("m1", "r1", "first ask"));
    space.messages.push(request("m2", "r2", "second ask"));
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = { status: "running", steps: [] };
    space.runs.r2 = { status: "running", steps: [] };
    space.holdRunShow("r1");
    space.holdRunShow("r2");
    const view = await openChat({ settled: false });
    await waitFor(() => expect(space.runShows).toContain("r1"));

    space.activeRuns.h1 = "r2";
    space.resume([]);
    await waitFor(() => expect(space.runShows).toContain("r2"));
    expect(view.container.querySelector(".chat__loading")).toBeNull();
    expect(view.container.querySelector(".chat__stream")?.textContent).toContain("first ask");
    space.releaseRunShow("r2");
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());

    space.releaseRunShow("r1");
    await drain();
    expect(view.container.querySelector(".activity")).toBeTruthy();
  });

  it("stops waiting for a pending Run when a newer Run starts", async () => {
    space.messages.push(request("m1", "r1", "first ask"));
    space.messages.push(request("m2", "r2", "second ask"));
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = { status: "running", steps: [] };
    space.runs.r2 = { status: "running", steps: [] };
    space.holdRunShow("r1");
    space.holdRunShow("r2");
    const view = await openChat({ settled: false });
    await waitFor(() => expect(space.runShows).toContain("r1"));

    space.activeRuns.h1 = "r2";
    space.resume([]);
    await waitFor(() => expect(space.runShows).toContain("r2"));
    space.runs.r3 = { status: "running", steps: [] };
    record("neha.run.started", { chat: "h1", run: "r3", bot: "b1", command: "c3", message: "m3" });
    await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
    expect(view.container.querySelector(".activity")).toBeTruthy();

    space.releaseRunShow("r1");
    space.releaseRunShow("r2");
    await drain();
    expect(view.container.querySelector(".activity")).toBeTruthy();
  });

  it("keeps a reply read while the first Run answer was still in flight", async () => {
    space.messages.push(request("m1", "r1", "please work"));
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = { status: "succeeded", steps: [] };
    space.holdRunShow("r1");
    const view = await openChat({ settled: false });
    await waitFor(() => expect(space.runShows).toEqual(["r1"]));

    space.messages.push({
      id: "m2",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "The reply that landed while the Run read was pending.",
      at: "2026-01-01T00:00:01.000Z",
      seq: "2",
      run: "r1",
      file: null,
    });
    space.releaseRunShow("r1");
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream")?.textContent).toContain(
        "The reply that landed while the Run read was pending.",
      ),
    );
    expect(view.container.querySelector(".chat__loading")).toBeNull();
  });

  it("reveals the first stream before a slow Run read finishes", async () => {
    space.messages.push(request("m1", "r1", "please work"));
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = { status: "running", steps: [] };
    space.holdBotShow();
    space.holdRunShow("r1");
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector(".chat")).toBeTruthy());

    space.resume([]);
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream")?.textContent).toContain("please work"),
    );
    expect(view.container.querySelector(".chat__loading")).toBeNull();
    space.releaseBotShow();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    space.releaseRunShow("r1");
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    expect(view.container.querySelector(".chat__loading")).toBeNull();
  });

  it("opens the composer when an idle snapshot lands while a queued Run's read is in flight", async () => {
    // The Bot has one Run ahead, so the Message the User sends takes the second
    // place in its queue. The Space says the Chat holds no Run and is idle.
    space.statuses["h1"] = "idle";
    space.activeRuns["h1"] = null;
    space.runs["r9"] = { status: "queued", position: 1 };
    space.holdRunShow("r1");
    const view = await openChat();

    // The Message the User sends queues second. The composer stays live while
    // the Run it sent waits.
    send(view, "second ask");
    await waitFor(() => expect(queueText(view)).toBe("Waiting behind 1 request"));
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    // The read about the Run that queued is on its way.
    await waitFor(() => expect(space.runShows).toContain("r1"));

    // The Space's word lands: the Chat holds no Run and is idle. The page lets
    // go of the follow and the place it held before the read answers.
    space.resume([]);
    await waitFor(() => expect(view.container.querySelector(".composer__queue")).toBeNull());
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(view.container.querySelector(".activity")).toBeNull();

    // The read answers late, about a Run the Space no longer names: it must not
    // put the Chat back to work or close the composer.
    space.releaseRunShow("r1");
    await drain();
    expect(view.container.querySelector(".composer__queue")).toBeNull();
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(view.container.querySelector(".activity")).toBeNull();
  });

  it("follows the Run the Bot names, not the one the list named", async () => {
    // Two requests in the Chat, each waiting for its own approval. The Space
    // names r1 as the Run the Chat follows.
    space.messages.push(request("m1", "r1", "first request"));
    space.messages.push(request("m2", "r2", "second request"));
    space.statuses["h1"] = "waiting";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "waiting", approval: "a1" };
    space.runs["r2"] = { status: "waiting", approval: "a2" };
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
    });
    const view = await openChat();
    // Initial boot reads the list once and hydrates attention from the opening
    // snapshot without repeating `chat_list`.
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThanOrEqual(
        1,
      ),
    );
    await waitFor(() => expect(space.runShows).toContain("r1"));

    // r1 was answered while the page sat, and the Chat now waits on r2.
    space.activeRuns["h1"] = "r2";
    const read = space.runShows.length;
    fireEvent.click(element(view, ".roster__item:nth-of-type(1) .roster__row"));
    await waitFor(() => expect(space.runShows.length).toBeGreaterThan(read));

    // The page reads the record about the Run the Bot names, not the older one
    // the list still carried, and the Chat still waits.
    expect(space.runShows[read]).toBe("r2");
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    expect(badges(view)).toEqual(["Waiting on you: Shell command · printf hi > a.txt"]);
  });

  it("opens the composer when a Chat revalidates after the Bot says it is idle, though the list said Working", async () => {
    // The list read while the Run worked, and it named no Run for the Chat.
    space.statuses["h1"] = "working";
    space.extraBots.push(space.otherBot);
    space.chats.push({ ...space.chats[0]!, id: "h2", bot: "b2" } as (typeof space.chats)[number]);
    const view = await openChat();
    // Initial boot reads the list once and hydrates attention from the opening
    // snapshot without repeating `chat_list`.
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "attention_list").length).toBeGreaterThanOrEqual(
        1,
      ),
    );

    // The Run ended while the page sat, and the Bot's own answer knows it.
    // Re-open the Chat by moving to another Bot and back: clicking the already
    // ready Chat itself is a no-op.
    space.statuses["h1"] = "idle";
    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await waitFor(() => expect(badges(view)).toEqual([]));

    // The Bot's word is the newest one the page has, so the Chat is idle.
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(view.container.querySelector(".activity")).toBeNull();
    expect(view.queryByRole("button", { name: "Approval needed" })).toBeNull();
  });

  it("keeps the composer live and free of a sending mode while a Run works", async () => {
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "running" };
    space.messages.push(request("m1", "r1", "please work"));
    const view = await openChat();

    // The Run works, so the composer's end control carries Stop and the
    // composer stays live; no per-Message mode or generic caption sits above it.
    await waitFor(() => expect(element(view, ".composer__send.composer__stop")).toBeTruthy());
    expect(view.container.querySelector(".composer__mode")).toBeNull();
    expect(view.container.querySelector(".composer__pending")).toBeNull();
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(view.container.querySelector(".composer__queue")).toBeNull();
    expect(
      element<HTMLButtonElement>(view, ".composer__send.composer__stop").getAttribute("aria-label"),
    ).toContain("Stop");
  });
});
