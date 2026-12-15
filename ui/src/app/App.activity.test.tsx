// What the Chat shows while a Run works: one quiet summary of its steps, the
// tools it used, how each action ended, and the Files the Run produced.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { PlanEntry, Usage } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { emitComputerChanged, space, usageOf } from "@/test/fakeSpace";
import { drain, element, openChat, record, useView, type View } from "@/test/view";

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
  usage: Usage | null = null,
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
  record("neha.run.finished", { run, status: "failed", reply: reply.id, usage, error });
}

function cardText(view: View): string {
  return view.container.querySelector(".activity")?.textContent ?? "";
}

// The card's one line: what the Run works on now, or how it ended.
function title(view: View): string {
  return view.container.querySelector(".activity__title")?.textContent ?? "";
}

// The tools a stopped or failed Run names beside its state.
function history(view: View): string | null {
  return view.container.querySelector(".activity__history")?.textContent ?? null;
}

function stepRows(view: View): string[] {
  return Array.from(view.container.querySelectorAll(".activity__step")).map(
    (row) => row.textContent ?? "",
  );
}

function usageRows(view: View): { label: string; value: string }[] {
  return Array.from(view.container.querySelectorAll(".activity__usage .usage-counts__row")).map(
    (row) => ({
      label: row.querySelector("dt")?.textContent ?? "",
      value: row.querySelector("dd")?.textContent ?? "",
    }),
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

// What one expanded card says about its plan's lines.
function planRows(view: View): string[] {
  return Array.from(view.container.querySelectorAll(".activity__plan-entry")).map(
    (row) => row.textContent ?? "",
  );
}

describe("App run activity", () => {
  it("shows all five Usage counters in contract order with token units", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    space.runs["r1"] = {
      status: "running",
      usage: usageOf({
        uncached_input: 1_234,
        cache_read: 0,
        cache_write: 56,
        output: 7,
        reasoning: 1,
      }),
    };
    record("neha.run.step", {
      run: "r1",
      step: 1,
      // This is one Model call, not the Run total. The client must refresh the
      // Space's whole-Run total instead of adding or replacing with it.
      usage: usageOf({ output: 999 }),
      tool_calls: [],
    });
    await waitFor(() => expect(title(view)).toBe("Working · Step 1"));

    await openCard(view);
    await waitFor(() =>
      expect(usageRows(view)).toEqual([
        { label: "Uncached input", value: "1,234 tokens" },
        { label: "Cache read", value: "0 tokens" },
        { label: "Cache write", value: "56 tokens" },
        { label: "Output", value: "7 tokens" },
        { label: "Reasoning", value: "1 token" },
      ]),
    );

    flush(() => setLocale("zh-CN"));
    expect(usageRows(view).map((row) => row.label)).toEqual([
      "未缓存输入",
      "缓存读取",
      "缓存写入",
      "输出",
      "推理",
    ]);
    expect(usageRows(view).map((row) => row.value)).toEqual([
      "1,234 个 Token",
      "0 个 Token",
      "56 个 Token",
      "7 个 Token",
      "1 个 Token",
    ]);
  });

  it("refreshes the Space's total after reply and step signals", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    space.runs["r1"] = {
      status: "running",
      usage: usageOf({ uncached_input: 1_000, output: 10 }),
    };
    record("neha.run.step", {
      run: "r1",
      step: 1,
      usage: usageOf({ uncached_input: 1_000, output: 10 }),
      tool_calls: [],
    });
    await openCard(view);
    await waitFor(() => expect(usageRows(view)[0]?.value).toBe("1,000 tokens"));
    const second = usageOf({ cache_read: 200, output: 5 });
    space.runs["r1"].usage = usageOf({ uncached_input: 1_000, cache_read: 200, output: 15 });
    record("neha.run.reply", {
      run: "r1",
      step: 2,
      content: null,
      calls: [],
      usage: second,
    });
    record("neha.run.step", { run: "r1", step: 2, usage: second, tool_calls: [] });
    await waitFor(() => expect(title(view)).toBe("Working · Step 2"));
    await waitFor(() =>
      expect(usageRows(view).map((row) => row.value)).toEqual([
        "1,000 tokens",
        "200 tokens",
        "0 tokens",
        "15 tokens",
        "0 tokens",
      ]),
    );

    failRun(
      "r1",
      { id: "m2", text: "I could not finish this." },
      "the Provider is not reachable",
      usageOf({ uncached_input: 1_500, cache_read: 200, output: 20, reasoning: 2 }),
    );
    await waitFor(() => expect(title(view)).toBe("Failed · Step 2"));
    expect(usageRows(view).map((row) => row.value)).toEqual([
      "1,500 tokens",
      "200 tokens",
      "0 tokens",
      "20 tokens",
      "2 tokens",
    ]);
  });

  it("uses the backend total when one step has multiple billed replies", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    space.runs["r1"] = { status: "running", usage: usageOf({ output: 30 }) };

    record("neha.run.reply", {
      run: "r1",
      step: 1,
      content: null,
      calls: [],
      usage: usageOf({ output: 10 }),
    });
    record("neha.run.reply", {
      run: "r1",
      step: 1,
      content: null,
      calls: [],
      usage: usageOf({ output: 20 }),
    });

    await openCard(view);
    await waitFor(() =>
      expect(usageRows(view).map((row) => row.value)).toEqual([
        "0 tokens",
        "0 tokens",
        "0 tokens",
        "30 tokens",
        "0 tokens",
      ]),
    );
  });

  it("ignores an older run_show that arrives after a newer Usage total", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    space.runs["r1"] = {
      status: "running",
      usage: usageOf({ output: 30 }),
      usage_seq: "20",
    };
    record("neha.run.step", {
      run: "r1",
      step: 1,
      usage: usageOf({ output: 30 }),
      tool_calls: [],
    });
    await openCard(view);
    await waitFor(() =>
      expect(usageRows(view).map((row) => row.value)).toEqual([
        "0 tokens",
        "0 tokens",
        "0 tokens",
        "30 tokens",
        "0 tokens",
      ]),
    );

    // A later full snapshot describes an older ledger. It must not replace the
    // total already accepted from usage_seq 20.
    space.runs["r1"] = {
      status: "running",
      usage: usageOf({ output: 10 }),
      usage_seq: "10",
    };
    space.holdRunShow("r1");
    const old = space.runHolds["r1"];
    if (!old) throw new Error("no held run_show");
    const before = space.runShows.length;
    space.resume([]);
    await waitFor(() => expect(space.runShows.length).toBeGreaterThan(before));
    old.release();
    await drain();
    expect(usageRows(view).map((row) => row.value)).toEqual([
      "0 tokens",
      "0 tokens",
      "0 tokens",
      "30 tokens",
      "0 tokens",
    ]);
  });

  it("shows a cancelled Run's accepted Usage", async () => {
    workingChat();
    space.messages.push({
      id: "m2",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "stopped",
      at: "2026-01-01T00:00:01.000Z",
      seq: "2",
      run: "r1",
      file: null,
    });
    space.runs["r1"] = {
      status: "cancelled",
      usage: usageOf({ output: 30 }),
      usage_seq: "42",
    };
    space.statuses["h1"] = "failed";
    space.activeRuns["h1"] = null;
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    await waitFor(() => expect(view.container.querySelector(".activity--stopped")).toBeTruthy());
    await openCard(view);
    const values = () => usageRows(view).map((row) => row.value);
    expect(values()).toEqual(["0 tokens", "0 tokens", "0 tokens", "30 tokens", "0 tokens"]);
  });

  it("keeps the current Usage when a snapshot omits usage_seq", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    space.runs["r1"] = {
      status: "running",
      usage: usageOf({ output: 30 }),
      usage_seq: "20",
    };
    record("neha.run.step", {
      run: "r1",
      step: 1,
      usage: usageOf({ output: 30 }),
      tool_calls: [],
    });
    await openCard(view);
    await waitFor(() =>
      expect(usageRows(view).map((row) => row.value)).toEqual([
        "0 tokens",
        "0 tokens",
        "0 tokens",
        "30 tokens",
        "0 tokens",
      ]),
    );

    space.runs["r1"] = {
      status: "running",
      usage: usageOf({ output: 10 }),
      usage_seq: null,
    };
    record("neha.run.step", {
      run: "r1",
      step: 2,
      usage: usageOf({ output: 10 }),
      tool_calls: [],
    });
    await waitFor(() => expect(cardText(view)).toContain("Step 2"));
    await drain();
    expect(usageRows(view).map((row) => row.value)).toEqual([
      "0 tokens",
      "0 tokens",
      "0 tokens",
      "30 tokens",
      "0 tokens",
    ]);
  });

  it("coalesces same-tick Usage events into one run_show", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    space.runs["r1"] = {
      status: "running",
      usage: usageOf({ output: 30 }),
      usage_seq: "20",
    };
    space.holdRunShow("r1");
    const before = space.runShows.length;
    record("neha.run.reply", {
      run: "r1",
      step: 1,
      content: null,
      calls: [],
      usage: usageOf({ output: 10 }),
    });
    record("neha.run.step", {
      run: "r1",
      step: 1,
      usage: usageOf({ output: 10 }),
      tool_calls: [],
    });
    await drain();
    expect(space.runShows.length).toBe(before + 1);
    space.releaseRunShow("r1");
    await drain();
  });

  it("queues one follow-up Usage read when an event arrives in flight", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    space.runs["r1"] = {
      status: "running",
      usage: usageOf({ output: 30 }),
      usage_seq: "20",
    };
    space.holdRunShow("r1");
    const before = space.runShows.length;
    record("neha.run.reply", {
      run: "r1",
      step: 1,
      content: null,
      calls: [],
      usage: usageOf({ output: 10 }),
    });
    await waitFor(() => expect(space.runShows.length).toBe(before + 1));

    record("neha.run.step", {
      run: "r1",
      step: 1,
      usage: usageOf({ output: 10 }),
      tool_calls: [],
    });
    space.releaseRunShow("r1");
    await waitFor(() => expect(space.runShows.length).toBe(before + 2));
  });

  it("offers no disclosure until a Run has details", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(title(view)).toBe("Working"));
    expect(view.container.querySelector(".activity button")).toBeNull();
    record("neha.run.step", { run: "r1", step: 1, usage: usageOf(), tool_calls: [] });
    await waitFor(() => expect(title(view)).toBe("Working · Step 1"));

    // A step alone or a zero Usage total gives the reader nothing to expand.
    expect(view.container.querySelector(".activity button")).toBeNull();
    expect(view.container.querySelector(".activity [aria-expanded]")).toBeNull();
    expect(view.container.querySelector(".activity__chev")).toBeNull();
  });

  it("names the steps and tools of the Run the page follows", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());

    // The Run works on its first step and asks a tool to do something.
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
    await waitFor(() => expect(cardText(view)).toBe("Shell command"));
    await openCard(view);
    expect(stepRows(view)).toEqual(["Step 1Shell commandRunning"]);

    // The action ends: the line goes back to the state and the step, and the
    // tool it used lives only in the opened step.
    record("neha.action.finished", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      status: "succeeded",
      output: "hi",
      error: null,
    });
    await waitFor(() => expect(stepRows(view)).toEqual(["Step 1Shell commandSucceeded"]));
    expect(title(view)).toBe("Working · Step 1");
    expect(history(view)).toBeNull();

    // A second step's action runs, and the line names it instead of the tool the
    // Run finished. It then fails, which the card names without its arguments.
    record("neha.run.step", { run: "r1", step: 2, usage: null, tool_calls: [] });
    record("neha.action.started", {
      run: "r1",
      step: 2,
      action: "act2",
      tool: "write_file",
      arguments: { path: "notes/a.txt" },
    });
    await waitFor(() => expect(title(view)).toBe("Write file"));
    record("neha.action.finished", {
      run: "r1",
      step: 2,
      action: "act2",
      tool: "write_file",
      status: "failed",
      output: null,
      error: "the folder is not granted",
    });
    await waitFor(() => expect(stepRows(view)[1]).toContain("Failed"));
    expect(stepRows(view)[1]).toContain("Step 2");
    expect(stepRows(view)[1]).toContain("Write file");
    expect(title(view)).toBe("Working · Step 2");
    expect(history(view)).toBeNull();
    // A tool's arguments never reach the surface.
    expect(cardText(view)).not.toContain("printf hi > a.txt");
    expect(cardText(view)).not.toContain("notes/a.txt");
  });

  it("opens live activity on a separate page and returns to the same draft", async () => {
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
    await waitFor(() => expect(title(view)).toBe("Shell command"));
    const head = element<HTMLButtonElement>(view, "button.activity__head");

    // The stream stays calm: one line naming the action in flight, with no
    // "Working" or step beside it and no progress bar for a Run with no plan.
    expect(head.getAttribute("aria-haspopup")).toBe("dialog");
    expect(view.container.querySelector(".activity__steps")).toBeNull();
    expect(cardText(view)).not.toContain("Working");
    expect(cardText(view)).not.toContain("Step 1");
    expect(view.container.querySelector(".activity__progress")).toBeNull();
    expect(view.container.querySelector(".activity__count")).toBeNull();

    const field = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(field, { target: { value: "My next question" } }));
    flush(() => fireEvent.click(head));
    const page = view.getByRole("dialog", { name: "Run details" });
    expect(page.querySelector(".activity__steps")).toBeTruthy();
    expect(field.closest("[inert]")).toBeTruthy();
    expect(space.frames.some((frame) => frame.name === "run_trace")).toBe(false);
    expect(stepRows(view)).toEqual(["Step 1Shell commandRunning"]);

    flush(() => fireEvent.click(element(view, ".activity-page .page__back")));
    await waitFor(() => expect(document.activeElement).toBe(head));
    expect(field.closest("[inert]")).toBeNull();
    expect(field.value).toBe("My next question");
    expect(view.container.querySelector(".activity__steps")).toBeNull();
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

    // The Bot's reply carries the File, and names the Run that made it.
    record("neha.message.added", {
      chat: "h1",
      message: "m2",
      text: "here is the report",
      file: "f1",
      run: "r1",
    });
    // The File names itself once the Chat reads the record again; it is the
    // detail that makes the card openable.
    await openCard(view);
    await waitFor(() => expect(view.container.querySelector(".activity .file-card")).toBeTruthy());
    expect(element(view, ".activity .file-card").textContent).toContain("report.pdf");
    expect(element(view, ".activity .file-card").getAttribute("href")).toBe("/api/files/f1");
  });

  it("takes a newer word about an action the record already reported", async () => {
    workingChat();
    // The Space compacted this Run: it knows the action, but not how it ended.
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
    expect(stepRows(view)).toEqual(["Step 1Shell commandUnknown"]);

    // The record says the action ended, and the card takes that word.
    space.runs["r1"] = {
      status: "running",
      steps: [{ index: 1, tool_calls: 1 }],
      actions: [{ id: "act1", step: 1, tool: "shell", status: "succeeded" }],
    };
    space.resume([]);
    await waitFor(() => expect(stepRows(view)).toEqual(["Step 1Shell commandSucceeded"]));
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
    expect(stepRows(view).some((row) => row.includes("Unknown"))).toBe(true);
    expect(stepRows(view).some((row) => row.includes("Running"))).toBe(false);
  });

  it("shows the picture a recorded action made", async () => {
    workingChat();
    const digest = "ab".repeat(32);
    space.runs["r1"] = {
      status: "running",
      steps: [{ index: 1, tool_calls: 1 }],
      actions: [{ id: "act1", step: 1, tool: "shell", status: "succeeded", image: digest }],
    };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));

    await openCard(view);
    await waitFor(() => expect(view.container.querySelector(".activity__image")).toBeTruthy());
    const image = element<HTMLImageElement>(view, ".activity__image");
    expect(image.getAttribute("src")).toBe("/api/runs/r1/actions/act1/image");
    expect(image.getAttribute("alt")).toBe("Screenshot");
  });

  it("shows the picture an action's result reports", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.action.started", { run: "r1", step: 1, action: "act1", tool: "shell" });
    record("neha.action.finished", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      status: "succeeded",
      output: "screenshot 1280x800",
      error: null,
      image: "ab".repeat(32),
    });

    await openCard(view);
    await waitFor(() => expect(view.container.querySelector(".activity__image")).toBeTruthy());
    const image = element<HTMLImageElement>(view, ".activity__image");
    expect(image.getAttribute("src")).toBe("/api/runs/r1/actions/act1/image");
  });

  it("shows the reason when a Run failed before its first step", async () => {
    workingChat();
    // The Provider could not be reached, so the Run failed with no step and no
    // action behind it: its reason is all the record holds.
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

    // The card is there, opened, with the reason the Run gave.
    await waitFor(() =>
      expect(element(view, ".activity__reason").textContent).toContain(
        "the Provider is not reachable",
      ),
    );
    expect(element<HTMLButtonElement>(view, ".activity__head").getAttribute("aria-expanded")).toBe(
      "true",
    );
    expect(title(view)).toBe("Failed");
    expect(history(view)).toBeNull();
    expect(element(view, ".chat__state--failed").textContent).toBe("Failed");
    // The Run is over, so the composer opens again.
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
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
    record("neha.action.finished", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      status: "failed",
      output: null,
      error: "the shell is not reachable",
    });
    // The tool ended before the Run failed, so the line already went back to
    // the state and the step; the tool it used is only in the opened steps.
    await waitFor(() => expect(title(view)).toBe("Working · Step 1"));
    expect(history(view)).toBeNull();
    await openCard(view);
    expect(stepRows(view)).toEqual(["Step 1Shell commandFailed"]);

    // The Run fails: the card opens itself, because the reason is why it failed.
    failRun("r1", { id: "m2", text: "I could not finish this." }, "the shell is not reachable");
    await waitFor(() => expect(title(view)).toBe("Failed · Step 1"));
    expect(element<HTMLButtonElement>(view, ".activity__head").getAttribute("aria-expanded")).toBe(
      "true",
    );
    expect(element(view, ".activity__reason").textContent).toContain("the shell is not reachable");
    // A failed Run with no plan still names the tools it used beside its state.
    expect(history(view)).toBe("Shell command");
    // The Chat reads the record again, and the Bot's failure Message is in the
    // stream, in its place.
    await waitFor(() => expect(view.container.querySelectorAll(".chat__text")).toHaveLength(2));
    const texts = Array.from(view.container.querySelectorAll(".chat__text")).map(
      (node) => node.textContent ?? "",
    );
    expect(texts).toEqual(["please work", "I could not finish this."]);

    // The User can fold it away again.
    flush(() => fireEvent.click(element(view, ".activity__head")));
    expect(element<HTMLButtonElement>(view, ".activity__head").getAttribute("aria-expanded")).toBe(
      "false",
    );
    expect(view.container.querySelector(".activity__reason")).toBeNull();
  });

  it("marks the Chat header failed and closes the composer", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    expect(element(view, ".chat__state").textContent).toBe("Working");

    failRun("r1", { id: "m2", text: "I could not finish this." }, "the shell is not reachable");
    await waitFor(() => expect(element(view, ".chat__state--failed").textContent).toBe("Failed"));
    expect(view.container.querySelector(".chat__state--working")).toBeNull();
    // The composer opens again: the Run is over.
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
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
    await waitFor(() => expect(title(view)).toBe("Shell command"));

    flush(() => setLocale("zh-CN"));
    // The action in flight is named in the reader's language, and it is the
    // only thing the line says: no state or step sits beside it.
    expect(title(view)).toBe("终端命令");
    expect(cardText(view)).not.toContain("正在处理");
    expect(cardText(view)).not.toContain("第 1 步");
    await openCard(view);
    expect(stepRows(view)).toEqual(["第 1 步终端命令进行中"]);

    record("neha.action.finished", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      status: "succeeded",
      output: "hi",
      error: null,
    });
    await waitFor(() => expect(stepRows(view)).toEqual(["第 1 步终端命令成功"]));
    expect(title(view)).toBe("正在处理 · 第 1 步");
    expect(history(view)).toBeNull();
  });

  it("shows the reopened Run's authoritative total and refreshes it after a step", async () => {
    workingChat();
    space.runs["r1"] = {
      status: "running",
      usage: usageOf({ uncached_input: 1_000, cache_read: 200, output: 15 }),
      steps: [
        { index: 1, tool_calls: 1 },
        { index: 2, tool_calls: 1 },
      ],
      actions: [
        { id: "act1", step: 1, tool: "shell", status: "succeeded" },
        { id: "act2", step: 2, tool: "read_file", status: "succeeded" },
      ],
    };
    space.messages.push({
      id: "m2",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "the report is ready",
      at: "2026-01-01T00:00:03.000Z",
      seq: "2",
      run: "r1",
      file: null,
    });
    // The Space says the Chat works on r1, so opening it follows that Run.
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));

    await openCard(view);
    expect(stepRows(view)).toEqual(["Step 1Shell commandSucceeded", "Step 2Read fileSucceeded"]);
    expect(usageRows(view).map((row) => row.value)).toEqual([
      "1,000 tokens",
      "200 tokens",
      "0 tokens",
      "15 tokens",
      "0 tokens",
    ]);
    // The event is only a refresh signal; the Space's new whole-Run total is
    // the value shown, never the event's single-call counters.
    space.runs["r1"].usage = usageOf({
      uncached_input: 1_000,
      cache_read: 200,
      cache_write: 300,
      output: 22,
    });
    record("neha.run.step", {
      run: "r1",
      step: 3,
      usage: usageOf({ cache_write: 300, output: 7 }),
      tool_calls: [],
    });
    await waitFor(() => expect(title(view)).toBe("Working · Step 3"));
    await waitFor(() =>
      expect(usageRows(view).map((row) => row.value)).toEqual([
        "1,000 tokens",
        "200 tokens",
        "300 tokens",
        "22 tokens",
        "0 tokens",
      ]),
    );
    expect(cardText(view)).toContain("Step 2");
    // The Run's reply is in the stream beside the card.
    const texts = Array.from(view.container.querySelectorAll(".chat__text")).map(
      (node) => node.textContent ?? "",
    );
    expect(texts).toContain("the report is ready");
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

    // Another client's User uploaded the File and sent it with their request:
    // the Message names the Run it started, but the File is theirs, not the
    // Run's work. Only a Bot reply carries a File into a Run's card.
    record(
      "neha.message.added",
      { chat: "h1", message: "m9", text: "have a look at this", file: "f9", run: "r1" },
      { kind: "user", id: "u2" },
    );
    await drain();
    // Nothing on the Run's card came from the User's File: the row has no
    // detail to open and never names it.
    expect(view.container.querySelector(".activity button")).toBeNull();
    expect(view.container.querySelector(".activity .file-card")).toBeNull();
    expect(cardText(view)).not.toContain("notes.txt");
  });

  it("shows a plan's progress in the title row instead of the step", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.run.step", { run: "r1", step: 1, usage: null, tool_calls: [] });
    await waitFor(() => expect(title(view)).toBe("Working · Step 1"));
    expect(view.container.querySelector(".activity__progress")).toBeNull();

    // A plan with nothing done still shows its bar and its count.
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(7, 0) });
    await waitFor(() => expect(element(view, ".activity__count").textContent).toBe("0 / 7"));
    const head = element<HTMLButtonElement>(view, ".activity__head");
    expect(head.getAttribute("aria-haspopup")).toBe("dialog");
    expect(title(view)).toBe("Line 1");
    // The plan replaces the step on the title row.
    expect(cardText(view)).not.toContain("Step 1");
    const bar = element(view, ".activity__progress");
    expect(bar.getAttribute("role")).toBe("progressbar");
    expect(bar.getAttribute("aria-label")).toBe("Plan");
    expect(bar.getAttribute("aria-valuemin")).toBe("0");
    expect(bar.getAttribute("aria-valuemax")).toBe("7");
    expect(bar.getAttribute("aria-valuenow")).toBe("0");
    expect(bar.getAttribute("aria-valuetext")).toBe("0 of 7 done");
    expect(element<HTMLElement>(view, ".activity__progress-fill").style.width).toBe("0%");
    // The card is still folded: the count is visible text without opening it.
    expect(view.container.querySelector(".activity__plan")).toBeNull();

    // A later write replaces the whole plan, and the bar follows it.
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(7, 3) });
    await waitFor(() => expect(element(view, ".activity__count").textContent).toBe("3 / 7"));
    // The line names the plan entry the Run is on, not a bare state.
    expect(title(view)).toBe("Line 4");
    expect(element(view, ".activity__progress").getAttribute("aria-valuenow")).toBe("3");
    expect(element(view, ".activity__progress").getAttribute("aria-valuetext")).toBe("3 of 7 done");
    expect(element<HTMLElement>(view, ".activity__progress-fill").style.width).toBe("43%");

    // An empty list clears the plan, and the title row goes back to the step.
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: [] });
    await waitFor(() => expect(view.container.querySelector(".activity__progress")).toBeNull());
    expect(view.container.querySelector(".activity__count")).toBeNull();
    expect(title(view)).toBe("Working · Step 1");
  });

  it("lists a plan's entries with their states before the actions", async () => {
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
    await waitFor(() => expect(view.container.querySelector(".activity__progress")).toBeTruthy());
    // The plan's current entry says more about the work than the tool does.
    await waitFor(() => expect(title(view)).toBe("Write the report"));

    await openCard(view);
    expect(planRows(view)).toEqual([
      "Read the requestDone",
      "Write the reportIn progress",
      "Send the reportPending",
    ]);
    // The states differ by their words and their markers, not by color alone.
    expect(view.container.querySelectorAll(".activity__plan-entry--done .icon")).toHaveLength(1);
    expect(
      view.container.querySelectorAll(".activity__plan-entry--doing .activity__plan-dot"),
    ).toHaveLength(1);
    expect(
      view.container.querySelectorAll(".activity__plan-entry--pending .activity__plan-dot"),
    ).toHaveLength(1);
    // The plan comes first, then the actions under their own label.
    const parts = Array.from(
      element(view, ".activity").querySelectorAll(
        ".activity__plan, .activity__label, .activity__steps",
      ),
    ).map((node) => node.className);
    expect(parts).toEqual(["activity__plan", "activity__label", "activity__steps"]);
    expect(element(view, ".activity__label").textContent).toBe("Actions");
    expect(stepRows(view)).toEqual(["Step 1Shell commandRunning"]);

    // The plan's copy is in the reader's language too.
    flush(() => setLocale("zh-CN"));
    expect(planRows(view)).toEqual([
      "Read the request完成",
      "Write the report进行中",
      "Send the report待开始",
    ]);
    expect(element(view, ".activity__label").textContent).toBe("操作");
  });

  it("opens a failed Run's card with its plan and its reason", async () => {
    workingChat();
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(3, 1) });
    await waitFor(() => expect(element(view, ".activity__count").textContent).toBe("1 / 3"));

    failRun("r1", { id: "m2", text: "I could not finish this." }, "the shell is not reachable");
    await waitFor(() => expect(title(view)).toBe("Failed"));
    // The card opens itself, and the plan it held is still there.
    expect(element<HTMLButtonElement>(view, ".activity__head").getAttribute("aria-expanded")).toBe(
      "true",
    );
    expect(view.container.querySelector(".chat__live")).toBeNull();
    expect(planRows(view)).toHaveLength(3);
    expect(element(view, ".activity__count").textContent).toBe("1 / 3");
    expect(element(view, ".chat__stream .activity__reason").textContent).toContain(
      "the shell is not reachable",
    );
  });

  it("restores a reopened Chat's plan from the Space's answer", async () => {
    workingChat();
    // The record holds the Run's plan only: its steps and actions are gone.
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

    // The answer seeds the card, so a Run with a plan and nothing else still
    // shows its progress and its lines.
    await waitFor(() => expect(element(view, ".activity__count").textContent).toBe("1 / 3"));
    expect(element(view, ".activity__progress").getAttribute("aria-valuemax")).toBe("3");
    // The plan's current entry is the line, so the restored Run says what it
    // does rather than a bare "Working".
    expect(title(view)).toBe("Write the report");
    await openCard(view);
    expect(planRows(view)).toEqual([
      "Read the requestDone",
      "Write the reportIn progress",
      "Send the reportPending",
    ]);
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
    await waitFor(() => expect(states(view)).toEqual(["Working 5/7"]));
    space.releaseRunShow("r1");
    // The held answer decides when the stream may reveal itself: wait for the
    // loading line to go before reading the card the late answer describes.
    await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
    expect(states(view)).toEqual(["Working 5/7"]);
    await waitFor(() =>
      expect(view.container.querySelector(".activity__count")?.textContent).toBe("5 / 7"),
    );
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
    expect(element(view, ".activity__status").textContent).toBe("Waking…");

    // A Workspace restore is the same wait: the live wake status stays.
    space.hostedComputer.starting = false;
    space.hostedComputer.asleep = true;
    space.hostedComputer.restoring = true;
    emitComputerChanged("p5");
    await waitFor(() => expect(title(view)).toBe("Waking Default Computer…"));
    expect(element(view, ".activity__status").textContent).toBe("Waking…");

    // Once the Hosted Computer comes online, the live wake message gives way to
    // the normal running tool state.
    space.hostedComputer.online = true;
    space.hostedComputer.asleep = false;
    space.hostedComputer.starting = false;
    space.hostedComputer.restoring = false;
    emitComputerChanged("p5");
    await waitFor(() => expect(title(view)).toBe("Shell command"));
    expect(cardText(view)).not.toContain("Waking");
    expect(element(view, ".activity__status").textContent).toBe("Running");
  });
});
