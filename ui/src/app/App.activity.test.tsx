// What the Chat shows while a Run works: one quiet L0 line, its inline L1
// panel, the stream's failure and stop rows, and the reader an action opens.
import { fireEvent, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { PlanEntry } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { emitComputerChanged, runListItem, runTraceResult, space } from "@/test/fakeSpace";
import { drain, element, openChat, record, rosterRow, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// A Chat that holds a Message, so its Run's activity shows beside it.
function workingChat() {
  space.messages.push({
    id: "m1",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text: "please work",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run: null,
    file: null,
  });
}

// The record ends a Run, with the Bot's failure Message and why it failed.
function failRun(
  run: string,
  reply: { id: string; text: string },
  error: string,
  errorCode?: string,
) {
  space.runs[run] = { status: "failed" };
  space.messages.push({
    id: reply.id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: reply.text,
    at: "2026-01-01T00:00:01.000Z",
    seq: "3",
    run,
    file: null,
  });
  record("neha.message.added", {
    chat: "h1",
    message: reply.id,
    text: reply.text,
    file: null,
    run,
  });
  record("neha.run.finished", {
    run,
    status: "failed",
    reply: reply.id,
    usage: null,
    error,
    ...(errorCode ? { error_code: errorCode } : {}),
  });
}

function cardText(view: View): string {
  return view.container.querySelector(".activity")?.textContent ?? "";
}

function type(view: View, text: string) {
  flush(() =>
    fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), { target: { value: text } }),
  );
}

function submit(view: View) {
  fireEvent.submit(element(view, "form.composer"));
}

function botReply(id: string, run: string, text: string) {
  space.messages.push({
    id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text,
    at: "2026-01-01T00:00:01.000Z",
    seq: "3",
    run,
    file: null,
  });
  record("neha.message.added", { chat: "h1", message: id, text, file: null, run });
}

// The card's one line: what the Run works on now, or how it ended.
function title(view: View): string {
  return view.container.querySelector(".activity__title")?.textContent ?? "";
}

function flowRows(view: View): HTMLElement[] {
  return Array.from(
    view.container.querySelectorAll<HTMLElement>(
      ".activity__flow [data-action], .activity__flow [data-subagent]",
    ),
  );
}

// Files and Usage can make a plain status expandable after the Run starts.
async function openCard(view: View) {
  const head = await waitFor(() => element<HTMLButtonElement>(view, "button.activity__head"));
  if (head.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(head));
}

// A plan of `total` lines where the first `done` lines are done, the next is
// being worked on, and the rest wait.
function plan(total: number, done: number): PlanEntry[] {
  return Array.from({ length: total }, (_, index) => ({
    title: `Line ${index + 1}`,
    state: index < done ? "done" : index === done ? "doing" : "pending",
  }));
}

// What each Bot's row says about its Chat's state.
function states(view: View): string[] {
  return Array.from(view.container.querySelectorAll(".roster__state")).map(
    (state) => state.textContent ?? "",
  );
}

// What one opened panel says about its plan's lines.
function planRows(view: View): string[] {
  return Array.from(view.container.querySelectorAll(".activity__plan-entry")).map(
    (row) => row.textContent ?? "",
  );
}

describe("App run activity", () => {
  it("offers no disclosure until a Run has details", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(title(view)).toBe("Thinking…"));
    expect(view.container.querySelector(".activity button")).toBeNull();
    expect(view.container.querySelector(".activity [aria-expanded]")).toBeNull();
    expect(view.container.querySelector(".activity__chev")).toBeNull();
    record("neha.run.step", { run: "r1", step: 1, usage: null, tool_calls: [] });
    await waitFor(() => expect(title(view)).toBe("Thinking…"));
    expect(view.container.querySelector(".activity button")).toBeNull();
  });

  it("names the Run's actions in the L0 line and keeps the step count to its quiet tail", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());

    record("neha.run.step", {
      run: "r1",
      step: 1,
      usage: null,
      tool_calls: [{ id: "call1", tool: "shell" }],
    });
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi > a.txt" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi > a.txt…"));
    // The step count is the quiet tail beside the phrase, never the phrase.
    expect(title(view)).not.toContain("Step 1");
    expect(view.container.querySelector(".activity__step")?.textContent).toBe("Step 1");
    expect(view.container.querySelector(".activity__pace")?.getAttribute("aria-hidden")).toBe(
      "true",
    );
    await openCard(view);
    expect(flowRows(view).map((row) => row.textContent)).toEqual([
      "Shell command · printf hi > a.txt",
    ]);
    expect(element(view, ".activity__mark").getAttribute("aria-label")).toBe("Running");

    record("neha.action.finished", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      status: "succeeded",
      output: "hi",
      error: null,
    });
    await waitFor(() =>
      expect(element(view, ".activity__mark").getAttribute("aria-label")).toBe("Succeeded"),
    );
    expect(title(view)).toBe("Shell command · printf hi > a.txt · Thinking next…");

    record("neha.run.step", { run: "r1", step: 2, usage: null, tool_calls: [] });
    record("neha.action.started", {
      run: "r1",
      step: 2,
      action: "act2",
      tool: "write_file",
      arguments: { path: "notes/a.txt" },
    });
    await waitFor(() => expect(title(view)).toBe("Write file · notes/a.txt…"));
    expect(flowRows(view).map((row) => row.textContent)).toContain("Write file · notes/a.txt");
    record("neha.action.finished", {
      run: "r1",
      step: 2,
      action: "act2",
      tool: "write_file",
      status: "failed",
      output: null,
      error: "the folder is not granted",
    });
    await waitFor(() =>
      expect(element(view, '[data-action="act2"] .activity__mark').getAttribute("aria-label")).toBe(
        "Failed",
      ),
    );
  });

  it("opens the focused action in its detail sheet without expanding the L1 list", async () => {
    workingChat();
    // The own Message names the Run, so the activity row belongs to this
    // reader and may open the reader on one of its actions.
    const request = space.messages[0];
    if (!request) throw new Error("no user Message");
    request.run = "r1";
    request.runs = ["r1"];
    space.runs["r1"] = { status: "running" };
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "deploy", summary: "check deploy config" },
    });
    await waitFor(() => expect(title(view)).toBe("check deploy config…"));

    const field = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(field, { target: { value: "My next question" } }));
    const head = element<HTMLButtonElement>(view, ".activity__head");
    expect(head.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(head));
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector(".chat__live .activity__panel")).toBeTruthy();
    expect(screen.queryByRole("dialog", { name: "Work details" })).toBeNull();
    expect(field.closest("[inert]")).toBeNull();
    expect(view.container.querySelector(".chat__head")).toBeTruthy();
    expect(field.value).toBe("My next question");

    space.runTraces.r1 = runTraceResult(runListItem({ run: "r1" }), {
      steps: [
        {
          step: 1,
          omitted_actions: 0,
          actions: [
            {
              action: "act1",
              tool: "shell",
              status: "succeeded",
              summary: "check deploy config",
              arguments: { text: undefined, inlined: false, bytes: 120 },
              output: { text: undefined, inlined: false, bytes: 120 },
              truncated: false,
              omitted_bytes: 0,
            },
          ],
        },
      ],
    });
    space.runItemDetails["r1:action:act1"] = {
      run: "r1",
      action: {
        action: "act1",
        tool: "shell",
        arguments: { command: "deploy" },
        output: "deployed",
        truncated: false,
        omitted_bytes: 0,
      },
    };
    const row = element<HTMLButtonElement>(view, '.activity__flow [data-action="act1"]');
    row.focus();
    flush(() => fireEvent.click(row));
    const page = await waitFor(() => screen.getByRole("dialog", { name: "Work details" }));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /check deploy config/ }));
    await waitFor(() => expect(sheet.textContent).toContain("deployed"));
    expect(page.textContent).not.toContain("deployed");
    expect(space.frames.some((frame) => frame.name === "run_trace")).toBe(true);
    expect(space.frames.some((frame) => frame.name === "run_item_detail")).toBe(true);
    const readerRow = page.querySelector<HTMLButtonElement>('[data-action="act1"] button');
    expect(readerRow?.getAttribute("aria-expanded")).toBeNull();
    const back = page.querySelector<HTMLButtonElement>(".run-details__close");
    if (!back) throw new Error("no reader Close");
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(field.value).toBe("My next question");
    await waitFor(() => expect(document.activeElement).toBe(row));
  });

  it("names the Run's work in the reader's language", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));

    flush(() => setLocale("zh-CN"));
    expect(title(view)).toBe("正在终端命令：printf hi…");
    expect(cardText(view)).not.toContain("正在处理");
    // The step count follows the phrase into the reader's language, in the
    // quiet tail alone.
    expect(title(view)).not.toContain("第 1 步");
    expect(view.container.querySelector(".activity__step")?.textContent).toBe("第 1 步");
    await openCard(view);
    expect(flowRows(view).map((row) => row.textContent)).toEqual(["终端命令 · printf hi"]);
    expect(element(view, ".activity__mark").getAttribute("aria-label")).toBe("进行中");

    record("neha.action.finished", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      status: "succeeded",
      output: "hi",
      error: null,
    });
    await waitFor(() =>
      expect(element(view, ".activity__mark").getAttribute("aria-label")).toBe("成功"),
    );
    expect(title(view)).toBe("已完成「终端命令 · printf hi」，正在思考下一步");
  });

  it("opens itself with the reason when the Run fails", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    await openCard(view);
    record("neha.action.finished", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      status: "failed",
      output: null,
      error: "the shell is not reachable",
    });
    await waitFor(() =>
      expect(element(view, ".activity__mark").getAttribute("aria-label")).toBe("Failed"),
    );

    failRun("r1", { id: "m2", text: "I could not finish this." }, "the shell is not reachable");
    await waitFor(() => expect(title(view)).toBe("Failed"));
    await waitFor(() =>
      expect(
        element<HTMLButtonElement>(view, ".activity__head").getAttribute("aria-expanded"),
      ).toBe("true"),
    );
    expect(element(view, ".activity__reason").textContent).toContain("the shell is not reachable");
    expect(view.container.querySelector(".chat__live")).toBeNull();
    expect(view.container.querySelector(".chat__stream .activity")).toBeTruthy();
    await waitFor(() => expect(view.container.querySelectorAll(".chat__text")).toHaveLength(2));
    const texts = Array.from(view.container.querySelectorAll(".chat__text")).map(
      (node) => node.textContent ?? "",
    );
    expect(texts).toEqual(["please work", "I could not finish this."]);
  });

  it("shows the reason when a Run failed before its first step", async () => {
    workingChat();
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = {
      status: "failed",
      steps: [],
      actions: [],
      error: "the Provider is not reachable",
    };
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));

    await waitFor(() =>
      expect(element(view, ".activity__reason").textContent).toContain(
        "the Provider is not reachable",
      ),
    );
    // A failure-only Run shows its reason directly with no empty disclosure.
    expect(element<HTMLHeadingElement | HTMLDivElement>(view, ".activity__head").tagName).toBe(
      "DIV",
    );
    expect(title(view)).toBe("Failed");
    expect(element(view, ".chat__state--failed").textContent).toBe("Failed");
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
  });

  it("marks the Chat header failed and closes the composer", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    expect(view.container.querySelector(".chat__state")).toBeNull();

    failRun("r1", { id: "m2", text: "I could not finish this." }, "the shell is not reachable");
    await waitFor(() => expect(element(view, ".chat__state--failed").textContent).toBe("Failed"));
    expect(view.container.querySelector(".chat__state--working")).toBeNull();
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
  });

  it("keeps a truncated reply's generated text and shows the continue hint", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    failRun(
      "r1",
      { id: "m2", text: "partial answer" },
      "I could not answer: the Provider cut the reply at its output limit",
      "truncated",
    );
    await waitFor(() => expect(title(view)).toBe("Failed"));
    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(view.container.querySelectorAll(".chat__text")).toHaveLength(2));
    const texts = Array.from(view.container.querySelectorAll(".chat__text")).map(
      (node) => node.textContent ?? "",
    );
    expect(texts).toEqual(["please work", "partial answer"]);
    await waitFor(() =>
      expect(element(view, ".activity__reason").textContent).toContain(
        "内容较长，先发到这里；点「接着写」补完后面的内容。",
      ),
    );
    expect(element(view, ".activity__reason").textContent).not.toContain("I could not answer");
  });

  it("does not claim a truncated reply kept text when only the failure sentence is there", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    failRun("r1", { id: "m2", text: raw }, raw, "truncated");
    await waitFor(() => expect(title(view)).toBe("Failed"));
    flush(() => setLocale("zh-CN"));
    await waitFor(() =>
      expect(element(view, ".activity__reason").textContent).toContain(t("chat.failure.truncated")),
    );
    expect(element(view, ".activity__reason").textContent).not.toContain(
      t("chat.failure.truncated.partial"),
    );
  });

  it("explains a failed reply in the reader's language instead of the raw English error", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    const raw =
      "I could not answer: the Provider rejected the credential (HTTP 401): invalid API key";
    failRun("r1", { id: "m2", text: raw }, raw);
    await waitFor(() => expect(title(view)).toBe("Failed"));
    flush(() => setLocale("zh-CN"));
    await waitFor(() =>
      expect(element(view, ".activity__reason").textContent).toContain(
        t("chat.failure.auth_failed"),
      ),
    );
    expect(element(view, ".activity__reason").textContent).not.toContain("HTTP 401");
    // The failure-only Bot reply is carried by the expanded failed ActivityCard
    // directly below instead of repeating the same error sentence in a bubble.
    const texts = Array.from(view.container.querySelectorAll(".chat__text")).map(
      (node) => node.textContent ?? "",
    );
    expect(texts).toEqual(["please work"]);
  });

  it("keeps a truncated reply's prose even when it quotes the failure sentence", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    const partial =
      "Here is the kept prose; it mentions the Provider cut the reply at its output limit.";
    failRun(
      "r1",
      { id: "m2", text: partial },
      "I could not answer: the Provider cut the reply at its output limit",
      "truncated",
    );
    await waitFor(() => expect(title(view)).toBe("Failed"));
    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(view.container.querySelectorAll(".chat__text")).toHaveLength(2));
    const texts = Array.from(view.container.querySelectorAll(".chat__text")).map(
      (node) => node.textContent ?? "",
    );
    expect(texts).toEqual(["please work", partial]);
  });

  it("leaves a successful reply that quotes failure phrases as written", async () => {
    workingChat();
    const quoted =
      'The log said "The Model returned an empty reply." and "has no configured price" as examples.';
    space.messages.push({
      id: "m2",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: quoted,
      at: "2026-01-01T00:00:01.000Z",
      seq: "2",
      run: "r1",
      file: null,
    });
    const view = await openChat();
    flush(() => setLocale("zh-CN"));
    await waitFor(() =>
      expect(
        Array.from(view.container.querySelectorAll(".chat__text")).map(
          (node) => node.textContent ?? "",
        ),
      ).toEqual(["please work", quoted]),
    );
  });

  it("keeps an open L1 panel completed instead of closing it", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    await openCard(view);
    expect(view.container.querySelector(".chat__live .activity__panel")).toBeTruthy();

    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() =>
      expect(view.container.querySelector(".chat__live .activity--completed")).toBeTruthy(),
    );
    expect(element(view, ".chat__live .activity__title").textContent).toBe("Completed · 1 action");
    expect(view.container.querySelector(".chat__live .activity__panel")).toBeTruthy();
    expect(view.container.querySelector(".chat__live .activity__live")).toBeNull();
    const head = element<HTMLButtonElement>(view, ".chat__live .activity__head");
    expect(head.getAttribute("aria-expanded")).toBe("true");

    flush(() => fireEvent.click(head));
    await waitFor(() => expect(view.container.querySelector(".chat__live")).toBeNull());
  });

  it("clears the completed panel when the User sends the next message", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    await openCard(view);
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() =>
      expect(view.container.querySelector(".chat__live .activity--completed")).toBeTruthy(),
    );

    record(
      "neha.message.added",
      {
        chat: "h1",
        message: "m3",
        text: "next question",
        file: null,
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: null,
      },
      { kind: "user", id: "u1" },
    );
    await waitFor(() => expect(view.container.querySelector(".chat__live")).toBeNull());
    expect(view.container.querySelector(".activity--completed")).toBeNull();
  });

  it("anchors a completed panel above its Bot reply once the reply lands", async () => {
    workingChat();
    const request = space.messages[0];
    if (!request) throw new Error("no user Message");
    request.run = "r1";
    request.runs = ["r1"];
    space.runs["r1"] = { status: "running" };
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    await openCard(view);
    expect(view.container.querySelector(".chat__live .activity__panel")).toBeTruthy();

    const row = element<HTMLButtonElement>(view, '.chat__live [data-action="act1"]');
    row.focus();
    expect(document.activeElement).toBe(row);

    // The Run ends before its reply lands: the open panel stays in the live
    // strip above the composer for the moment it takes the reply to arrive.
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() =>
      expect(view.container.querySelector(".chat__live .activity--completed")).toBeTruthy(),
    );
    expect(view.container.querySelector(".chat__stream .activity--completed")).toBeNull();

    // The reply lands: the frozen panel moves above that reply, stays expanded,
    // is not duplicated, and keeps the reader's focus on the same control.
    botReply("m2", "r1", "Done.");
    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(
        ".chat__stream > .activity--completed",
      );
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    expect(view.container.querySelector(".chat__live")).toBeNull();
    expect(view.container.querySelectorAll(".activity--completed")).toHaveLength(1);
    const replyRow = element(view, '[data-message="m2"]').closest(".chat-row");
    expect(replyRow).toBeTruthy();
    expect(card.nextElementSibling).toBe(replyRow);
    expect(card.compareDocumentPosition(replyRow as Node) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
    expect(card.querySelector(".activity__panel")).toBeTruthy();
    expect(
      element<HTMLButtonElement>(view, ".chat__stream .activity__head").getAttribute(
        "aria-expanded",
      ),
    ).toBe("true");
    await waitFor(() =>
      expect(document.activeElement).toBe(card.querySelector('[data-action="act1"]')),
    );

    flush(() => fireEvent.click(element(view, ".chat__stream .activity__head")));
    await waitFor(() => expect(view.container.querySelector(".activity--completed")).toBeNull());
  });

  it("anchors a completed panel when its reply is already in the stream", async () => {
    workingChat();
    const request = space.messages[0];
    if (!request) throw new Error("no user Message");
    request.run = "r7";
    request.runs = ["r7"];
    space.runs["r7"] = { status: "running" };
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r7", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r7",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    await openCard(view);
    const row = element<HTMLButtonElement>(view, '.chat__live [data-action="act1"]');
    row.focus();
    expect(document.activeElement).toBe(row);

    // A reply already in the stream when the Run ends: the snapshot appears
    // above it directly, without ever passing through the live strip.
    botReply("m2", "r7", "Already answered.");
    await waitFor(() =>
      expect(element(view, '[data-message="m2"]').closest(".chat-row")).toBeTruthy(),
    );
    record("neha.run.finished", { run: "r7", status: "succeeded", reply: "m2", usage: null });
    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(
        ".chat__stream > .activity--completed",
      );
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    expect(view.container.querySelector(".chat__live")).toBeNull();
    expect(view.container.querySelectorAll(".activity--completed")).toHaveLength(1);
    expect(card.nextElementSibling).toBe(element(view, '[data-message="m2"]').closest(".chat-row"));
    expect(card.querySelector(".activity__panel")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(card.querySelector('[data-action="act1"]')),
    );

    // The next Message the reader sends still retires the anchored panel.
    type(view, "next question");
    submit(view);
    await waitFor(() => expect(view.container.querySelector(".activity--completed")).toBeNull());
  });

  it("keeps a stopped Run in the stream and expands its work", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    await openCard(view);

    record("neha.run.finished", { run: "r1", status: "cancelled", reply: null, usage: null });
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream .activity--stopped")).toBeTruthy(),
    );
    await waitFor(() => expect(view.container.querySelector(".chat__live")).toBeNull());
    const stopped = element<HTMLButtonElement>(view, ".activity--stopped .activity__head");
    expect(stopped.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector(".activity--stopped .activity__reason")).toBeNull();
    expect(flowRows(view).map((row) => row.textContent)).toContain("Shell command · printf hi");
    flush(() => fireEvent.click(stopped));
    await waitFor(() =>
      expect(view.container.querySelector(".activity--stopped .activity__panel")).toBeNull(),
    );
  });

  it("retires the stopped row when the User sends the next message", async () => {
    workingChat();
    space.runs["r7"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r7";
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r7", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r7",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    const stop = element<HTMLButtonElement>(view, ".composer__send.composer__stop");
    flush(() => fireEvent.click(stop));
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream .activity--stopped")).toBeTruthy(),
    );

    space.activeRuns["h1"] = null;
    space.statuses["h1"] = "idle";
    type(view, "next question");
    submit(view);
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream .activity--stopped")).toBeNull(),
    );
    await waitFor(() => expect(space.sent).toContainEqual({ chat: "h1", text: "next question" }));
    expect(view.container.querySelector(".activity--stopped")).toBeNull();

    // The new Run's reply does not bring the old stop back beside it.
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(element(view, ".activity__title").textContent).toBeTruthy());
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    botReply("m2", "r1", "A fresh answer.");
    await waitFor(() =>
      expect(element(view, '[data-message="m2"]').closest(".chat-row")).toBeTruthy(),
    );
    expect(view.container.querySelector(".activity--stopped")).toBeNull();
  });

  it("offers Continue on a stopped row and sends the continuation", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.run.finished", { run: "r1", status: "cancelled", reply: null, usage: null });
    await waitFor(() =>
      expect(view.getByRole("button", { name: t("chat.activity.continue") })).toBeTruthy(),
    );
    const button = view.getByRole("button", {
      name: t("chat.activity.continue"),
    }) as HTMLButtonElement;
    expect(button.textContent).toBe(t("chat.activity.continue"));
    flush(() => fireEvent.click(button));
    await waitFor(() => expect(space.sent).toContainEqual({ chat: "h1", text: "Continue" }));
  });

  it("retires the stopped row when the next Run finishes on its own", async () => {
    workingChat();
    space.runs["r1"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    // The Space moves on to the next Run as it answers the stop.
    space.activeRuns["h1"] = "r2";
    space.statuses["h1"] = "working";
    space.runs["r2"] = { status: "running" };
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(view, ".composer__send.composer__stop")),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream .activity--stopped")).toBeTruthy(),
    );

    // A new Run the page follows with no new Message: its own end retires the
    // earlier stop's row.
    record("neha.run.started", { chat: "h1", run: "r2", bot: "b1", command: "c2", message: "m1" });
    await waitFor(() =>
      expect(element(view, ".chat__live .activity__title").textContent).toBe("Thinking…"),
    );
    expect(view.container.querySelector(".activity--stopped")).toBeTruthy();
    space.runs["r2"] = { status: "succeeded" };
    space.activeRuns["h1"] = null;
    space.statuses["h1"] = "idle";
    record("neha.run.finished", { run: "r2", status: "succeeded", reply: null, usage: null });
    await waitFor(() => expect(view.container.querySelector(".activity--stopped")).toBeNull());
  });

  it("keeps a stopped predecessor's row until its queued successor finishes", async () => {
    space.inFlightMode = "queue";
    workingChat();
    const request = space.messages[0];
    if (!request) throw new Error("no user Message");
    request.run = "r7";
    request.runs = ["r7"];
    space.runs["r7"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r7";
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r7", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r7",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));

    // The reader queues a successor, then stops the working predecessor. The
    // predecessor's quiet row must stay while the queued Run takes its turn.
    type(view, "queue this next");
    submit(view);
    await waitFor(() => expect(element(view, ".composer__queue").textContent).toContain("Queued"));
    space.activeRuns["h1"] = "r1";
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__stop")));
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream .activity--stopped")).toBeTruthy(),
    );
    expect(element(view, ".composer__queue").textContent).toContain("Queued");

    const queued = space.runs["r1"];
    if (!queued) throw new Error("the queued Run is not recorded");
    queued.status = "running";
    space.activeRuns["h1"] = "r1";
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c2", message: "m2" });
    await waitFor(() =>
      expect(element(view, ".chat__live .activity__title").textContent).toBe("Thinking…"),
    );
    expect(view.container.querySelector(".activity--stopped")).toBeTruthy();
    queued.status = "succeeded";
    space.activeRuns["h1"] = null;
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() => expect(view.container.querySelector(".activity--stopped")).toBeNull());
  });

  it("retires the stopped row when the next Run fails", async () => {
    workingChat();
    space.runs["r1"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    space.activeRuns["h1"] = "r2";
    space.statuses["h1"] = "working";
    space.runs["r2"] = { status: "running" };
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(view, ".composer__send.composer__stop")),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream .activity--stopped")).toBeTruthy(),
    );

    // The next Run's own failure ends the earlier stop's row too, leaving the
    // failure as the one line of end.
    record("neha.run.started", { chat: "h1", run: "r2", bot: "b1", command: "c2", message: "m1" });
    await waitFor(() =>
      expect(element(view, ".chat__live .activity__title").textContent).toBe("Thinking…"),
    );
    space.activeRuns["h1"] = null;
    space.statuses["h1"] = "idle";
    failRun("r2", { id: "m2", text: "I could not finish this." }, "the shell is not reachable");
    await waitFor(() => expect(view.container.querySelector(".activity--stopped")).toBeNull());
    await waitFor(() => expect(view.container.querySelector(".activity--failed")).toBeTruthy());
  });

  it("clears the old stop before the send answers without wiping a newer stop", async () => {
    space.inFlightMode = "queue";
    workingChat();
    space.runs["r7"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r7";
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r7", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());

    // The Space moves to r8 as it answers the stop of r7.
    space.activeRuns["h1"] = "r8";
    space.runs["r8"] = { status: "running" };
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__stop")));
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream .activity--stopped")).toBeTruthy(),
    );

    // A new Run r8 works while r7's stop still reads. The reader sends a Message
    // and the Space holds its answer: the old stop clears before the answer.
    record("neha.run.started", { chat: "h1", run: "r8", bot: "b1", command: "c2", message: "m1" });
    await waitFor(() => expect(element(view, ".chat__live .activity").textContent).toBeTruthy());
    space.holdSendAck();
    type(view, "queue this next");
    submit(view);
    await waitFor(() => expect(space.sends).toBe(1));
    await waitFor(() => expect(view.container.querySelector(".activity--stopped")).toBeNull());

    // While the send's answer is still on its way, the working r8 is stopped.
    space.activeRuns["h1"] = "r1";
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__stop")));
    await waitFor(() =>
      expect(view.container.querySelector(".chat__stream .activity--stopped")).toBeTruthy(),
    );
    space.releaseSendAck();
    await waitFor(() => expect(space.sendsDone).toBe(1));
    // The send's late answer must not erase the stop that landed meanwhile.
    await waitFor(() => expect(element(view, ".composer__queue").textContent).toContain("Queued"));
    expect(view.container.querySelector(".activity--stopped")).toBeTruthy();

    // Once the queued Run it now follows finishes, the stop retires.
    const queued = space.runs["r1"];
    if (!queued) throw new Error("the queued Run is not recorded");
    queued.status = "running";
    space.activeRuns["h1"] = "r1";
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c3", message: "m2" });
    await waitFor(() =>
      expect(element(view, ".chat__live .activity__title").textContent).toBe("Thinking…"),
    );
    expect(view.container.querySelector(".activity--stopped")).toBeTruthy();
    queued.status = "succeeded";
    space.activeRuns["h1"] = null;
    space.statuses["h1"] = "idle";
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() => expect(view.container.querySelector(".activity--stopped")).toBeNull());
  });

  it("opens a live plan quick look from the single Chat's row without reading a trace", async () => {
    workingChat();
    const request = space.messages[0];
    if (!request) throw new Error("no user Message");
    request.run = "r1";
    request.runs = ["r1"];
    space.runs["r1"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    await waitFor(() => expect(view.container.querySelector(".chat__live .activity")).toBeTruthy());
    record("neha.run.planned", {
      run: "r1",
      step: 1,
      call: "call1",
      entries: [
        { title: "Read the request", state: "done" },
        { title: "Write the report", state: "doing" },
        { title: "Send the report", state: "pending" },
      ],
    });
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));
    const head = element<HTMLButtonElement>(view, ".chat__live .activity__head");
    // The summary opens the plan instead of expanding the old inline panel.
    expect(head.getAttribute("aria-expanded")).toBeNull();
    expect(space.frames.filter((frame) => frame.name === "run_trace")).toHaveLength(0);

    flush(() => fireEvent.click(head));
    await waitFor(() => expect(view.baseElement.querySelector(".plan-peek")).toBeTruthy());
    expect(view.baseElement.querySelector(".run-details")).toBeNull();
    expect(view.baseElement.querySelectorAll(".dialog")).toHaveLength(1);
    expect(element(view, ".plan-peek__progress").textContent).toBe("1 of 3 done");
    expect(
      [...view.baseElement.querySelectorAll(".plan-peek__step")].map((step) => step.textContent),
    ).toEqual(["Read the requestDone", "Write the reportIn progress", "Send the reportPending"]);
    // The quick look reads the live projection, never a second trace.
    expect(space.frames.filter((frame) => frame.name === "run_trace")).toHaveLength(0);
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view, ".plan-peek .dialog__close")),
    );

    // The inline actions the row used to expand in place stay reachable.
    const details = element<HTMLButtonElement>(view, ".chat__live .activity__plan-details");
    expect(details.textContent).toBe("View details");
    flush(() => fireEvent.click(element(view, ".plan-peek .dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".plan-peek")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(head));
    flush(() => fireEvent.click(details));
    await waitFor(() => expect(view.container.querySelector(".activity__flow")).toBeTruthy());
    expect(flowRows(view).map((row) => row.textContent)).toEqual(["Shell command · printf hi"]);
  });

  it("closes the plan quick look when the Run clears its plan", async () => {
    workingChat();
    const request = space.messages[0];
    if (!request) throw new Error("no user Message");
    request.run = "r1";
    request.runs = ["r1"];
    space.runs["r1"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(5, 1) });
    await waitFor(() => expect(title(view)).toBe("Line 2 · 1/5"));
    const head = await waitFor(() =>
      element<HTMLButtonElement>(view, ".chat__live .activity__head"),
    );
    flush(() => fireEvent.click(head));
    await waitFor(() => expect(view.baseElement.querySelector(".plan-peek")).toBeTruthy());
    expect(view.baseElement.querySelector(".plan-peek__step--doing")).toBeTruthy();

    record("neha.run.planned", { run: "r1", step: 1, call: "call2", entries: [] });
    await waitFor(() => expect(view.baseElement.querySelector(".plan-peek")).toBeNull());
    expect(view.baseElement.querySelector(".plan-peek__step")).toBeNull();
  });

  it("marks a finished Run's plan as no longer in progress", async () => {
    workingChat();
    const request = space.messages[0];
    if (!request) throw new Error("no user Message");
    request.run = "r1";
    request.runs = ["r1"];
    space.runs["r1"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(4, 1) });
    await waitFor(() => expect(title(view)).toBe("Line 2 · 1/4"));
    const head = await waitFor(() =>
      element<HTMLButtonElement>(view, ".chat__live .activity__head"),
    );
    flush(() => fireEvent.click(head));
    await waitFor(() => expect(view.baseElement.querySelector(".plan-peek")).toBeTruthy());
    expect(element(view, ".plan-peek__step--doing .plan-peek__state").textContent).toBe(
      "In progress",
    );

    const queued = space.runs["r1"];
    if (!queued) throw new Error("the Run is not recorded");
    queued.status = "succeeded";
    space.activeRuns["h1"] = null;
    space.statuses["h1"] = "idle";
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() =>
      expect(element(view, ".plan-peek__step--doing .plan-peek__state").textContent).toBe(
        "Not updated",
      ),
    );
    // A finished Run has nothing left to stop from the plan.
    expect(view.baseElement.querySelector(".plan-peek__stop")).toBeNull();
    flush(() => fireEvent.click(element(view, ".plan-peek .dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".plan-peek")).toBeNull());
  });

  it("shows a plan's progress in the L0 line and lists its entries in L1", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    expect(title(view)).toBe("Thinking…");
    expect(view.container.querySelector(".activity__progress")).toBeNull();

    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(7, 0) });
    await waitFor(() => expect(title(view)).toBe("Line 1"));
    const head = element<HTMLButtonElement>(view, ".activity__head");
    expect(head.getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector(".activity__plan")).toBeNull();
    flush(() => fireEvent.click(head));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".activity__plan-entry")).toHaveLength(7),
    );
    expect(element(view, ".activity__label").textContent).toContain("Plan");
    expect(element(view, ".activity__label").textContent).toContain("0 / 7");

    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(7, 3) });
    await waitFor(() => expect(title(view)).toBe("Line 4 · 3/7"));
    expect(element(view, ".activity__label").textContent).toContain("3 / 7");

    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: [] });
    await waitFor(() => expect(title(view)).toBe("Thinking…"));
    expect(view.container.querySelector(".activity__plan")).toBeNull();
  });

  it("lists a plan's entries with their states before the action stream", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.run.planned", {
      run: "r1",
      step: 1,
      call: "call1",
      entries: [
        { title: "Read the request", state: "done" },
        { title: "Write the report", state: "doing" },
        { title: "Send the report", state: "pending" },
      ],
    });
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() => expect(title(view)).toBe("Shell command · printf hi…"));

    await openCard(view);
    expect(planRows(view)).toEqual([
      "Read the requestDone",
      "Write the reportIn progress",
      "Send the reportPending",
    ]);
    expect(view.container.querySelectorAll(".activity__plan-entry--done .icon")).toHaveLength(1);
    expect(
      view.container.querySelectorAll(".activity__plan-entry--doing .activity__plan-dot"),
    ).toHaveLength(1);
    expect(
      view.container.querySelectorAll(".activity__plan-entry--pending .activity__plan-dot"),
    ).toHaveLength(1);
    const panel = element(view, ".activity__panel");
    const parts = Array.from(panel.querySelectorAll(".activity__plan, .activity__stream")).map(
      (node) => node.className,
    );
    expect(parts).toEqual(["activity__plan", "activity__stream"]);
    expect(flowRows(view).map((row) => row.textContent)).toEqual(["Shell command · printf hi"]);

    flush(() => setLocale("zh-CN"));
    expect(planRows(view)).toEqual([
      "Read the request完成",
      "Write the report进行中",
      "Send the report待开始",
    ]);
  });

  it("opens a failed Run's card with its plan and its reason", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(3, 1) });
    await waitFor(() => expect(title(view)).toBe("Line 2 · 1/3"));

    failRun("r1", { id: "m2", text: "I could not finish this." }, "the shell is not reachable");
    await waitFor(() => expect(title(view)).toBe("Failed"));
    const head = element<HTMLButtonElement>(view, ".activity__head");
    expect(head.getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector(".chat__live")).toBeNull();
    expect(element(view, ".chat__stream .activity__reason").textContent).toContain(
      "the shell is not reachable",
    );
    expect(planRows(view)).toHaveLength(0);

    // The reader can open the Step log on request.
    flush(() => fireEvent.click(head));
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(planRows(view)).toHaveLength(3);
    expect(element(view, ".activity__label").textContent).toContain("1 / 3");
  });

  it("restores a reopened Chat's plan from the Space's answer", async () => {
    workingChat();
    space.runs["r1"] = {
      status: "running",
      plan: [
        { title: "Read the request", state: "done" },
        { title: "Write the report", state: "doing" },
        { title: "Send the report", state: "pending" },
      ],
    };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));

    await waitFor(() => expect(title(view)).toBe("Write the report · 1/3"));
    expect(view.container.querySelector(".activity__progress")).toBeNull();
    await openCard(view);
    expect(planRows(view)).toEqual([
      "Read the requestDone",
      "Write the reportIn progress",
      "Send the reportPending",
    ]);
    expect(element(view, ".activity__label").textContent).toContain("1 / 3");
  });

  it("names the Files the Run produced", async () => {
    workingChat();
    space.files.push({
      id: "f1",
      chat: "h1",
      name: "report.pdf",
      media_type: "application/pdf",
      size: 2048,
      sha256: "ab".repeat(32),
      author: { kind: "bot", id: "b1" },
      at: "2026-01-01T00:00:02.000Z",
      seq: "4",
    });
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());

    record("neha.message.added", {
      chat: "h1",
      message: "m2",
      text: "here is the report",
      file: "f1",
      run: "r1",
    });
    await openCard(view);
    await waitFor(() => expect(view.container.querySelector(".activity .file-card")).toBeTruthy());
    expect(element(view, ".activity .file-card").textContent).toContain("report.pdf");
    expect(element(view, ".activity .file-card__download").getAttribute("href")).toBe(
      "/api/files/f1",
    );
  });

  it("takes a newer word about an action the record already reported", async () => {
    workingChat();
    space.runs["r1"] = {
      status: "running",
      steps: [{ index: 1, tool_calls: 1 }],
      actions: [{ id: "act1", step: 1, tool: "shell", status: "unknown" }],
    };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    await openCard(view);
    expect(element(view, '[data-action="act1"] .activity__mark').getAttribute("aria-label")).toBe(
      "Unknown",
    );

    space.runs["r1"] = {
      status: "running",
      steps: [{ index: 1, tool_calls: 1 }],
      actions: [{ id: "act1", step: 1, tool: "shell", status: "succeeded" }],
    };
    space.resume([]);
    await waitFor(() =>
      expect(element(view, '[data-action="act1"] .activity__mark').getAttribute("aria-label")).toBe(
        "Succeeded",
      ),
    );
  });

  it("keeps a terminal Run's unknown action non-running", async () => {
    workingChat();
    space.runs["r1"] = {
      status: "failed",
      steps: [{ index: 1, tool_calls: 1 }],
      actions: [
        {
          id: "act1",
          step: 1,
          tool: "screen_act",
          arguments: { actions: [{ kind: "left_click", x: 1, y: 2 }] },
          status: "unknown",
        },
      ],
      error: "the Provider failed",
    };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    await openCard(view);
    // run_show cannot prove this old action is running. A terminal Run must
    // not promote Unknown to Running and leave a stale screen gesture behind.
    expect(element(view, '[data-action="act1"] .activity__mark').getAttribute("aria-label")).toBe(
      "Unknown",
    );
    expect(
      view.container.querySelector('[data-action="act1"] .activity__mark--running'),
    ).toBeNull();
  });

  it("leaves a File the User uploaded out of the Run's work", async () => {
    workingChat();
    space.files.push({
      id: "f9",
      chat: "h1",
      name: "notes.txt",
      media_type: "text/plain",
      size: 12,
      sha256: "cd".repeat(32),
      author: { kind: "user", id: "u1" },
      at: "2026-01-01T00:00:02.000Z",
      seq: "4",
    });
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());

    record(
      "neha.message.added",
      { chat: "h1", message: "m9", text: "have a look at this", file: "f9", run: "r1" },
      { kind: "user", id: "u2" },
    );
    await drain();
    expect(view.container.querySelector(".activity button")).toBeNull();
    expect(view.container.querySelector(".activity .file-card")).toBeNull();
    expect(cardText(view)).not.toContain("notes.txt");
  });

  it("shows live wake status on ActivityCard while a running action waits on a Hosted Computer", async () => {
    workingChat();
    space.bot.computer = "p5";
    space.hostedComputer.online = false;
    space.hostedComputer.asleep = false;
    space.hostedComputer.starting = true;

    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "a1",
      tool: "shell",
      computer: "p5",
    });

    await waitFor(() => expect(title(view)).toBe("Waking Default Computer…"));
    await openCard(view);
    expect(element(view, ".activity__mark").getAttribute("aria-label")).toBe("Running");

    space.hostedComputer.starting = false;
    space.hostedComputer.asleep = true;
    space.hostedComputer.restoring = true;
    emitComputerChanged("p5");
    await waitFor(() => expect(title(view)).toBe("Waking Default Computer…"));

    space.hostedComputer.online = true;
    space.hostedComputer.asleep = false;
    space.hostedComputer.starting = false;
    space.hostedComputer.restoring = false;
    emitComputerChanged("p5");
    await waitFor(() => expect(title(view)).toBe("Shell command…"));
    expect(cardText(view)).not.toContain("Waking");
  });

  it("opens the Bot's Computer settings from the queue-exhausted hint without stopping the Run", async () => {
    const QUEUE_BUSY = "the Hosted Computer is busy and could not start right now";
    workingChat();
    space.bot.computer = "p5";
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "failed", steps: [], actions: [], error: QUEUE_BUSY };
    const view = await openChat();
    await waitFor(() =>
      expect(view.container.querySelector(".activity__queue-hint--panel")).toBeTruthy(),
    );
    const hint = element<HTMLElement>(view, ".activity__queue-hint--panel");
    expect(hint.dataset.queueHint).toBe("useLocal");
    const link = hint.querySelector<HTMLButtonElement>(".queue-hint__link");
    if (!link) throw new Error("no Local Computer switch");
    expect(link.textContent).toBe(
      t("chat.activity.queuedHint.useLocal.link", { computer: "Workstation" }),
    );
    flush(() => fireEvent.click(link));
    await waitFor(() => expect(view.container.querySelector(".bot-panel")).toBeTruthy());
    expect(element(view, ".bot-panel").getAttribute("data-bot-section")).toBe("computer");
    // The hint only navigates: the failed Run was not stopped or retried.
    expect(space.stoppedRuns).toEqual([]);
  });

  it("names a plan's done count in the Chat list's Working mark", async () => {
    workingChat();
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    // Another Chat's Run starts, and the page knows no plan for it yet.
    record("neha.run.started", { chat: "h2", run: "r2", bot: "b2", command: "c2", message: "m2" });
    await waitFor(() => expect(states(view)).toEqual(["Working"]));
    expect(element(view, ".roster__state").classList.contains("roster__state--working")).toBe(true);

    // The record names the Chat's plan, and the one Working mark carries it.
    record("neha.run.planned", { run: "r2", step: 1, call: "call2", entries: plan(7, 3) });
    await waitFor(() => expect(states(view)).toEqual(["Working 3/7"]));
    // The Bot's picture carries the working state, not a separate dot.
    const working = element(view, ".roster__state--working").closest(".roster__row");
    expect(working?.querySelector(".bav")?.className).toContain("bav--working");

    // The Run ends, so the mark goes and its plan with it.
    record("neha.run.finished", { run: "r2", status: "succeeded", reply: null, usage: null });
    await waitFor(() => expect(states(view)).toEqual([]));
  });

  it("shows a fresh page the progress a background Chat already holds", async () => {
    workingChat();
    // The page opens on h1. Another Chat already works, and its plan was
    // written before the page existed, so no event will name it.
    space.chats = [space.chat, space.otherChat];
    space.statuses["h2"] = "working";
    space.activeRuns["h2"] = "r2";
    space.runs["r2"] = { status: "running", plan: plan(7, 3) };

    const view = await openChat();

    // The Space's own answer about the Chat carries the progress, so a page
    // that reads the record afresh is not left with plain "Working", and it
    // reads no other Chat's Run to get it.
    await waitFor(() => expect(states(view)).toEqual(["Working 3/7"]));
    expect(space.runShows).not.toContain("r2");
  });

  it("keeps a background Chat's count when another device approves its Run", async () => {
    workingChat();
    space.chats = [space.chat, space.otherChat];
    space.statuses["h2"] = "waiting";
    space.activeRuns["h2"] = "r1";
    space.runs["r1"] = { status: "waiting", approval: "a1", plan: plan(3, 1) };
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
    await waitFor(() =>
      expect(states(view)).toEqual(["Waiting on you: Shell command · printf hi > a.txt"]),
    );

    // Another device approves the Run: the page hears the Run work again, but
    // its saved Chat list still says waiting. The saved count belongs to the
    // same Run, so the mark keeps it.
    record(
      "neha.approval.decided",
      { approval: "a1", run: "r1", allow: true },
      { kind: "user", id: "u1" },
    );
    await waitFor(() => expect(states(view)).toEqual(["Working 1/3"]));
  });

  it("drops the count when the record clears the plan", async () => {
    workingChat();
    space.chats = [space.chat, space.otherChat];
    space.statuses["h2"] = "working";
    space.activeRuns["h2"] = "r2";
    space.runs["r2"] = { status: "running", plan: plan(7, 3) };

    const view = await openChat();
    await waitFor(() => expect(states(view)).toEqual(["Working 3/7"]));

    // A cleared plan is a word the record wrote: the cold answer's count does
    // not outlive it.
    record("neha.run.planned", { run: "r2", step: 1, call: "call2", entries: [] });
    await waitFor(() => expect(states(view)).toEqual(["Working"]));
  });

  it("keeps the record's newer plan over a read that answers late", async () => {
    workingChat();
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    space.runs["r1"] = { status: "running", plan: plan(7, 3) };
    space.holdRunShow("r1");

    const view = await openChat({ settled: false });
    await waitFor(() => expect(space.runShows).toContain("r1"));

    // The plan changes while the answer about the older one is still on its
    // way: the record's newer word wins, and the late read puts nothing back.
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(7, 5) });
    await waitFor(() =>
      expect(states(view)).toEqual([t("roster.solo.workingSteps", { done: 5, total: 7 })]),
    );
    space.releaseRunShow("r1");
    // The held answer decides when the stream may reveal itself: wait for the
    // loading line to go before reading the card the late answer describes.
    await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
    expect(states(view)).toEqual([t("roster.solo.workingSteps", { done: 5, total: 7 })]);
    await waitFor(() => expect(title(view)).toBe("Line 6 · 5/7"));
  });
});

describe("App working indicator honesty", () => {
  function startWorkingRun(run = "r1"): void {
    space.runs[run] = {
      status: "running",
      actions: [{ id: "a1", step: 1, tool: "shell", status: "running" }],
    };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = run;
  }

  function stopButton(view: View): HTMLButtonElement | null {
    return view.queryByRole<HTMLButtonElement>("button", {
      name: t("chat.stop.aria", { name: space.bot.name }),
    });
  }

  function rosterWorking(view: View): boolean {
    return rosterRow(view, space.bot.name).textContent?.includes(t("chat.working")) ?? false;
  }

  it("clears a stale working state across surfaces after a gapped reconnect snapshot", async () => {
    startWorkingRun();
    const view = await openChat();
    await waitFor(() => expect(stopButton(view)).not.toBeNull());
    await waitFor(() => expect(rosterWorking(view)).toBe(true));

    // The cursor expired while the page was away: the Space now reports the
    // Chat failed with no active Run.
    space.runs.r1 = { status: "failed", error: "boom" };
    space.statuses.h1 = "failed";
    space.activeRuns.h1 = null;
    flush(() => space.handlers?.onSnapshot?.([], "200", false));

    await waitFor(() => expect(stopButton(view)).toBeNull());
    await waitFor(() => expect(rosterWorking(view)).toBe(false));
    await waitFor(() => expect(view.queryAllByText(t("chat.failed")).length).toBeGreaterThan(0));
    expect(view.queryByText(t("chat.working"))).toBeNull();
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
  });

  it("hides Stop and pauses live work while offline, then restores it on online", async () => {
    const original = Object.getOwnPropertyDescriptor(navigator, "onLine");
    let online = true;
    Object.defineProperty(navigator, "onLine", { configurable: true, get: () => online });
    try {
      startWorkingRun();
      const view = await openChat();
      await waitFor(() => expect(stopButton(view)).not.toBeNull());
      await waitFor(() => expect(rosterWorking(view)).toBe(true));

      online = false;
      window.dispatchEvent(new Event("offline"));
      flush();
      await waitFor(() => expect(view.queryByText(t("connection.offline"))).not.toBeNull());
      await waitFor(() => expect(stopButton(view)).toBeNull());
      await waitFor(() => expect(rosterWorking(view)).toBe(false));
      expect(view.queryByText(t("chat.working"))).toBeNull();

      online = true;
      window.dispatchEvent(new Event("online"));
      flush();
      await waitFor(() => expect(view.queryByText(t("connection.offline"))).toBeNull());
      await waitFor(() => expect(stopButton(view)).not.toBeNull());
      await waitFor(() => expect(rosterWorking(view)).toBe(true));
    } finally {
      if (original) Object.defineProperty(navigator, "onLine", original);
      else Reflect.deleteProperty(navigator, "onLine");
    }
  });

  it("converges quietly when Stop hits a Run that already finished", async () => {
    startWorkingRun();
    const view = await openChat();
    await waitFor(() => expect(stopButton(view)).not.toBeNull());
    // The Run ended on the Space before the click; the stale page still offers
    // Stop, and the Space refuses it as already finished.
    space.runs.r1 = { status: "succeeded" };
    space.statuses.h1 = "idle";
    space.activeRuns.h1 = null;
    flush(() => fireEvent.click(stopButton(view) as HTMLButtonElement));

    await waitFor(() => expect(stopButton(view)).toBeNull());
    await waitFor(() => expect(rosterWorking(view)).toBe(false));
    expect(view.queryByRole("alert")).toBeNull();
    expect(view.queryByText(t("chat.work.stopFailed"))).toBeNull();
  });
});
