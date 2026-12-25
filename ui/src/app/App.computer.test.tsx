// The Chat's Computer panel: the third column a wide viewport shows beside the
// roster and the conversation. It states what the record knows about the
// visible Chat's Computer and work, and its screen frame says what screen
// capability is available without pretending a remote screen is open.
import { cleanup, fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { PlanEntry } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { emitComputerChanged, space } from "@/test/fakeSpace";
import {
  desktop,
  drain,
  element,
  mobile,
  openBotPanel,
  openChat,
  openComputerPanel,
  record,
  renderApp,
  rosterRow,
  setViewWidth,
  useView,
  type View,
} from "@/test/view";
import { openComputer, openComputers } from "./App.manage.testkit";

const planProgressHook = vi.hoisted(() => ({
  override: null as ((plan: readonly PlanEntry[]) => { done: number; total: number }) | null,
}));

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/pages/chat/model/runs", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/pages/chat/model/runs")>();
  return {
    ...actual,
    planProgress: (plan: readonly PlanEntry[]) =>
      planProgressHook.override ? planProgressHook.override(plan) : actual.planProgress(plan),
  };
});

// A Chat that holds a Message, so its Run's activity has a request to follow.
function workingChat(run: string | null = null) {
  if (run) space.runs[run] = { status: "running" };
  space.messages.push({
    id: "m1",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text: "please work",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run,
    file: null,
  });
}

// A plan of `total` lines where the first `done` lines are done, the next is
// being worked on, and the rest wait.
function plan(total: number, done: number): PlanEntry[] {
  return Array.from({ length: total }, (_, index) => ({
    title: `Line ${index + 1}`,
    state: index < done ? "done" : index === done ? "doing" : "pending",
  }));
}

// What one fact row of the panel says, found by its label.
function fact(view: View, label: string): string | null {
  const row = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".computer__fact")).find(
    (known) => known.querySelector("dt")?.textContent === label,
  );
  return row?.querySelector("dd")?.textContent ?? null;
}

// The panel's one state word, when it states one.
function stateText(view: View): string {
  return element(view, ".computer__ongoing-title").textContent ?? "";
}

async function inspectComputer() {
  const view = await openChat();
  await openComputerPanel(view);
  return view;
}

describe("the Chat's Computer panel", () => {
  useView();

  it("keeps machine details behind a disclosure in the Bot sidebar", async () => {
    desktop();
    const view = await inspectComputer();

    // The shell says the Chat is the surface, and the panel is its third column.
    expect(element(view, ".app").className).toContain("app--chat");
    const panel = element(view, ".computer");
    expect(panel.getAttribute("aria-label")).toBe("Details for Scout");
    expect(element(view, "#computer-panel-title").textContent).toBe("Computer");
    const details = element<HTMLDetailsElement>(view, ".computer details");
    expect(details.open).toBe(false);
    fireEvent.click(view.getByText("Details"));
    flush();
    expect(details.open).toBe(true);
    // The facts are the record's, in the reader's words.
    expect(fact(view, "Name")).toBe("Workstation");
    expect(fact(view, "Kind")).toBe("Local Computer");
    expect(fact(view, "Status")).toBe("Online");
    expect(fact(view, "Sharing")).toBe("Shared");
    expect(fact(view, "Working directory")).toBe("/w");
    expect(panel.querySelector(".computer__work")).toBeNull();

    // An idle machine the reader cannot work on is one row; the disclosure
    // says why its screen is not here.
    const row = element(view, ".computer__machine-row");
    expect(row.textContent).toContain("Workstation");
    expect(row.textContent).toContain("Online");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "The local screen is unavailable.",
    );
    expect(fact(view, "Screen")).toBe("The local screen is unavailable.");
    expect(view.baseElement.querySelector(".computer__note")).toBeNull();
    // No fake control or preview stands inside the row.
    expect(row.matches("button, a, [role='button'], [tabindex]")).toBe(false);
    expect(
      row.querySelectorAll("button, a, input, textarea, select, [role='button'], [tabindex]")
        .length,
    ).toBe(0);
    expect(row.querySelectorAll("iframe, video, canvas, img, [role='img']").length).toBe(0);
  });

  it("shows the overview on wide screens and keeps the reader's choice when switching Chats", async () => {
    desktop();
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    // A wide Chat opens as two columns until the reader asks for the overview.
    expect(view.baseElement.querySelector(".computer")).toBeNull();
    expect(element(view, ".chat__name").getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector(".chat__name-chev")).toBeNull();
    expect(view.container.querySelector(".chat__bot-settings")).toBeNull();
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, ".computer__settings")).toBeTruthy());
    expect(view.container.querySelector(".chat__bot-settings")).toBeNull();

    flush(() => fireEvent.click(element(view, ".computer__close")));
    expect(view.baseElement.querySelector(".computer")).toBeNull();
    const reopen = element<HTMLButtonElement>(view, ".chat__name");
    expect(view.container.querySelector(".chat__bot-settings")).toBeNull();
    expect(reopen.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(document.activeElement).toBe(reopen));

    flush(() => fireEvent.click(reopen));
    expect(view.baseElement.querySelector(".computer")).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".computer__close")));
    fireEvent.click(rosterRow(view, space.otherBot.name));
    await waitFor(() =>
      expect(element(view, ".chat__name-text").textContent).toBe(space.otherBot.name),
    );
    expect(element(view, ".computer__bot-name").textContent).toBe(space.otherBot.name);
  });

  it("remembers an explicit wide overview choice across reloads", async () => {
    desktop();
    const view = await openChat();
    // The default is the conversation alone: two columns, overview closed.
    expect(view.baseElement.querySelector(".computer")).toBeNull();
    flush(() => fireEvent.click(element(view, ".chat__name")));
    expect(element(view, ".computer")).toBeTruthy();
    expect(localStorage.getItem("neha.chat.overview.v1")).toBe("open");
    cleanup();

    // A reload restores the reader's open choice.
    const reopened = await openChat();
    expect(reopened.baseElement.querySelector(".computer")).toBeTruthy();
    expect(element(reopened, ".chat__name").getAttribute("aria-expanded")).toBe("true");
    flush(() => fireEvent.click(element(reopened, ".computer__close")));
    expect(reopened.baseElement.querySelector(".computer")).toBeNull();
    expect(localStorage.getItem("neha.chat.overview.v1")).toBe("closed");
    cleanup();

    // The remembered close also survives the next load.
    const again = await openChat();
    expect(again.baseElement.querySelector(".computer")).toBeNull();
  });

  it("keeps the narrow overview a navigation step even when the wide choice is open", async () => {
    localStorage.setItem("neha.chat.overview.v1", "open");
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    // The remembered wide choice never covers the Chat on its own.
    expect(view.baseElement.querySelector(".computer")).toBeNull();
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, ".computer")).toBeTruthy());
    expect(view.container.querySelector(".chat-pane--covered")).toBeTruthy();
    flush(() => fireEvent.click(element(view, ".computer__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".computer")).toBeNull());
    expect(view.container.querySelector(".chat-pane--covered")).toBeNull();
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
  });

  it("keeps the count beside the approval state without opening a live plan", async () => {
    workingChat("r1");
    desktop();
    const view = await inspectComputer();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(4, 2) });
    await waitFor(() => expect(stateText(view)).toBe("Line 3"));

    space.statuses.h1 = "waiting";
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "Run check",
      reason: "first_use_local",
      rule: null,
      path_style: "posix",
    });
    record("neha.approval.requested", {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      acting: "u1",
      action: "act1",
      step: 1,
      call: "c1",
      tool: "shell",
      arguments: { command: "echo ok" },
      summary: "Run check",
      reason: "first_use_local",
      rule: null,
      cautions: [],
    });
    await waitFor(() => expect(stateText(view)).toBe("Waiting on you"));
    expect(element(view, ".computer__ongoing-sub").textContent).toBe("2 of 4 done");
    flush(() => fireEvent.click(element(view, "button.computer__ongoing")));
    await waitFor(() =>
      expect(element(view, "[data-run-details]").getAttribute("data-run-details")).toBe("r1"),
    );
    expect(view.baseElement.querySelector(".plan-peek")).toBeNull();
    await drain();
  });

  it("shows a Hosted Computer and hides a Workspace the Space does not name", async () => {
    desktop();
    // The Bot works on the Space Computer, a Hosted one with its Workspace.
    space.bot.computer = "p5";
    const hosted = await inspectComputer();
    expect(fact(hosted, "Name")).toBe("Default Computer");
    expect(fact(hosted, "Kind")).toBe("Hosted Computer");
    expect(fact(hosted, "Working directory")).toBe("/hosted");
    // A Hosted Computer has a screen of its own: the frame says where it opens.
    expect(element(hosted, ".computer__machine-row").textContent).toContain("Open screen");
    expect(element(hosted, ".computer__note").textContent).toContain("Take control pauses the Bot");
    // The frame is the Screen's own entry: choosing it opens the same surface
    // and leaves the panel without a second screen.
    flush(() => fireEvent.click(element(hosted, "button.computer__machine-head--action")));
    await waitFor(() => expect(hosted.container.querySelector(".screen")).toBeTruthy());
    expect(hosted.container.querySelector(".computer__machine-head--action")).toBeNull();

    // A Local Computer's record names no Workspace, so the panel says nothing.
    space.bot.computer = "p1";
    space.computer.working_dir = "";
    cleanup();
    const local = await inspectComputer();
    expect(fact(local, "Kind")).toBe("Local Computer");
    expect(fact(local, "Working directory")).toBeNull();
  });

  it("refreshes mounted Chat and Settings views after an ephemeral Computer change", async () => {
    desktop();
    const view = await inspectComputer();
    expect(fact(view, "Screen")).toBe("The local screen is unavailable.");
    expect(view.baseElement.querySelector(".computer__permissions")).toBeNull();

    await openComputers(view);
    await openComputer(view, "p1");
    const personalDetail = () => element<HTMLElement>(view, ".computers-detail");
    expect(personalDetail().textContent).not.toContain("Accessibility");

    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    space.computer.permissions = [{ kind: "accessibility", state: "granted" }];
    emitComputerChanged(space.computer.id);

    await waitFor(() =>
      expect(element(view, ".computer__machine-note").textContent).toBe(
        "This Computer reports a local screen.",
      ),
    );
    await waitFor(() =>
      expect(element(view, ".computer__permissions").textContent).toContain("Accessibility"),
    );
    flush(() => fireEvent.click(element(view, ".computer-device__permission")));
    await waitFor(() => expect(personalDetail().textContent).toContain("Accessibility · Granted"));
    expect(element(view, ".chat__screen").textContent).toContain("Watch");
    expect(element(view, ".chat__screen").getAttribute("aria-label")).toBe(
      "Watch Scout's screen read-only",
    );

    space.computer.online = false;
    space.computer.screen = false;
    space.computer.permissions = [];
    emitComputerChanged(space.computer.id);
    await waitFor(() => expect(fact(view, "Status")).toBe("Offline"));
    expect(element(view, ".computer__machine-note").textContent).toBe(
      "Not connected to the Space.",
    );
    expect(view.baseElement.querySelector(".computer__permissions")).toBeNull();
    expect(view.baseElement.querySelector(".chat__screen")).toBeNull();
    expect(personalDetail().textContent).not.toContain("Accessibility · Granted");
  });

  it("drops a stale BotShow when a Computer changes during Chat open", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    space.holdBotShow(true);
    try {
      flush(() => fireEvent.click(rosterRow(view, "Scout")));
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "bot_show")).toHaveLength(1),
      );

      space.computer.screen = true;
      space.computer.permissions = [{ kind: "accessibility", state: "granted" }];
      emitComputerChanged(space.computer.id);
      space.releaseBotShow();

      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
      flush(() => setViewWidth(1440));
      await openComputerPanel(view);
      await waitFor(() =>
        expect(fact(view, "Screen")).toBe("This Computer reports a local screen."),
      );
      expect(element(view, ".computer__permissions").textContent).toContain("Accessibility");
    } finally {
      space.releaseBotShow();
    }
  });

  it("clears stale screen and permissions after a resumed snapshot", async () => {
    desktop();
    space.computer.screen = true;
    space.computer.permissions = [{ kind: "accessibility", state: "granted" }];
    const view = await inspectComputer();
    expect(fact(view, "Screen")).toBe("This Computer reports a local screen.");
    expect(element(view, ".computer__permissions").textContent).toContain("Accessibility");

    await openComputers(view);
    await openComputer(view, "p1");
    const personalDetail = () => element<HTMLElement>(view, ".computers-detail");
    flush(() => fireEvent.click(element(view, ".computer-device__permission")));
    expect(personalDetail().textContent).toContain("Accessibility · Granted");

    // The browser was offline while the daemon disconnected and its permission
    // observation changed. No ephemeral notice reached this page.
    space.computer.screen = false;
    space.computer.permissions = [];
    space.resume([]);

    await waitFor(() => expect(fact(view, "Screen")).toBe("The local screen is unavailable."));
    expect(view.baseElement.querySelector(".computer__permissions")).toBeNull();
    await waitFor(() =>
      expect(personalDetail().textContent).not.toContain("Accessibility · Granted"),
    );
  });

  it("says a Hosted Computer without a screen runs commands and files only", async () => {
    desktop();
    space.bot.computer = "p5";
    space.hostedComputer.screen = false;
    const view = await inspectComputer();
    expect(fact(view, "Status")).toBe("Online");
    expect(fact(view, "Screen")).toBe("This Computer has no screen.");
    expect(element(view, ".computer__machine-row").textContent).toContain("Default Computer");
    expect(element(view, ".computer__note").textContent).toBe("It runs commands and files only.");
    // The Chat offers no Screen control for a Computer without one.
    expect(view.baseElement.querySelector(".chat__screen")).toBeNull();
  });

  it("shows an offline Computer as offline", async () => {
    desktop();
    space.computer.online = false;
    const view = await inspectComputer();
    expect(fact(view, "Status")).toBe("Offline");
    expect(view.baseElement.querySelector(".computer__fact dd .state-text--online")).toBeNull();
  });

  it("shows a Hosted Computer as asleep, starting, restoring, or awake", async () => {
    desktop();
    space.bot.computer = "p5";
    space.hostedComputer.online = false;
    space.hostedComputer.asleep = true;
    space.hostedComputer.starting = false;
    const asleep = await inspectComputer();
    expect(fact(asleep, "Status")).toBe("Asleep");
    expect(element(asleep, ".computer__machine-row").textContent).toContain("Open to wake");
    expect(asleep.container.querySelector(".computer__fact dd .state-text--online")).toBeNull();

    space.hostedComputer.asleep = false;
    space.hostedComputer.starting = true;
    cleanup();
    const starting = await inspectComputer();
    expect(fact(starting, "Status")).toBe("Setting up");
    expect(element(starting, ".computer__machine-row").textContent).toContain("Setting up");

    space.hostedComputer.restoring = true;
    cleanup();
    const restoring = await inspectComputer();
    expect(fact(restoring, "Status")).toBe("Restoring working directory");
    expect(element(restoring, ".computer__machine-row").textContent).toContain(
      "Restoring working directory",
    );
    expect(restoring.container.querySelector(".computer__fact dd .state-text--online")).toBeNull();
    expect(restoring.container.querySelector(".computer__fact dd .state-text--danger")).toBeNull();

    space.hostedComputer.restoring = false;
    space.hostedComputer.starting = false;
    space.hostedComputer.online = true;
    cleanup();
    const awake = await inspectComputer();
    expect(fact(awake, "Status")).toBe("Awake");
    expect(element(awake, ".computer__machine-row").textContent).toContain("Open screen");
    expect(awake.container.querySelector(".computer__fact dd .state-text--online")).toBeTruthy();
  });

  it("keeps the open plan in sync with the summary and folds long completed histories", async () => {
    workingChat("r1");
    desktop();
    const view = await inspectComputer();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(stateText(view)).toBe("Working"));

    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(7, 3) });
    await waitFor(() => expect(stateText(view)).toBe("Line 4"));
    expect(view.baseElement.querySelector(".plan-peek")).toBeNull();
    flush(() => fireEvent.click(element(view, "button.computer__ongoing")));
    const progress = await waitFor(() => element(view, ".plan-peek__progress"));
    expect(progress.getAttribute("role")).toBe("status");
    expect(progress.textContent).toBe("3 of 7 done");
    expect(view.baseElement.querySelectorAll(".plan-peek__step")).toHaveLength(7);
    expect(element(view, ".activity__title").textContent).toBe("Line 4 · 3/7");

    // The record replaces the plan, and the panel follows it.
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(7, 5) });
    await waitFor(() => expect(progress.textContent).toBe("5 of 7 done"));
    expect(stateText(view)).toBe("Line 6");
    expect(element(view, '.plan-peek [aria-current="step"] .plan-peek__title').textContent).toBe(
      "Line 6",
    );
    expect(view.baseElement.querySelectorAll(".plan-peek__step")).toHaveLength(2);
    flush(() => fireEvent.click(element(view, ".plan-peek__completed-toggle")));
    expect(view.baseElement.querySelectorAll(".plan-peek__step")).toHaveLength(7);
    expect(element(view, ".activity__title").textContent).toBe("Line 6 · 5/7");
    await drain();
  });

  it("keeps raw steps and tool logs out of the overview when there is no plan", async () => {
    workingChat();
    desktop();
    const view = await inspectComputer();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(stateText(view)).toBe("Working"));
    expect(view.baseElement.querySelector(".computer__now")).toBeNull();

    record("neha.run.step", { run: "r1", step: 1, usage: null, tool_calls: [] });
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "act1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await drain();
    expect(element(view, ".computer").textContent).not.toContain("Shell command");
    expect(element(view, ".computer").textContent).not.toContain("printf hi");

    // An action that ended is no longer the current work.
    record("neha.action.finished", {
      run: "r1",
      step: 1,
      action: "act1",
      status: "succeeded",
      error: null,
    });
    await waitFor(() => expect(view.baseElement.querySelector(".computer__tool")).toBeNull());
    expect(stateText(view)).toBe("Working");
  });

  it("names a wait for the User and a failure", async () => {
    desktop();
    space.statuses.h1 = "waiting";
    const waiting = await inspectComputer();
    expect(stateText(waiting)).toBe("Waiting on you");
    cleanup();

    space.statuses.h1 = "failed";
    const failed = await inspectComputer();
    expect(stateText(failed)).toBe("Failed");
  });

  it("hides the panel below its breakpoint and keeps the conversation", async () => {
    // The default test viewport answers no to the panel's query: it is below
    // the wide breakpoint.
    const view = await openChat();
    expect(view.baseElement.querySelector(".computer")).toBeNull();
    // The conversation keeps the main area, its header, and its composer.
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    expect(element(view, "form.composer")).toBeTruthy();
    expect(element(view, ".chat__stream")).toBeTruthy();
    // The shell still calls the surface the Chat.
    expect(element(view, ".app").className).toContain("app--chat");
  });

  it("keeps the panel and the draft as the window crosses its breakpoints", async () => {
    desktop();
    const view = await inspectComputer();
    // The Chat is a wide Chat: the panel is its third column.
    const chat = element(view, ".chat");
    const composer = element(view, "form.composer");
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    expect(element(view, ".computer")).toBeTruthy();
    const draft = "half a message";
    fireEvent.input(input, { target: { value: draft } });
    await waitFor(() => expect(input.value).toBe(draft));

    // The window narrows: the panel becomes a Chat-only drawer, and the Chat
    // keeps its view, its composer, and the draft it held.
    flush(() => setViewWidth(1024));
    expect(view.baseElement.querySelector(".computer")).toBeTruthy();
    expect(element(view, ".main").className).toContain("main--detail-overlay");
    expect(element(view, ".chat")).toBe(chat);
    expect(element(view, "form.composer")).toBe(composer);
    expect(input.value).toBe(draft);

    // The phone/tablet shell keeps the chosen detail as a navigation step.
    flush(() => setViewWidth(900));
    await waitFor(() => expect(element(view, ".computer")).toBeTruthy());
    expect(element(view, ".main").className).toContain("main--detail-dock");
    expect(input.value).toBe(draft);

    // Returning to the wide shell restores the three-column arrangement.
    flush(() => setViewWidth(1440));
    expect(element(view, ".computer")).toBeTruthy();
    expect(element(view, ".computer__machine-name").textContent).toBe("Workstation");
    expect(element(view, ".chat")).toBe(chat);
    expect(input.value).toBe(draft);
  });

  it("returns from the settings gear to the same Library with the Chat draft intact", async () => {
    desktop();
    const view = await inspectComputer();
    flush(() =>
      fireEvent.input(element(view, ".composer__input"), { target: { value: "Keep this draft" } }),
    );
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Library" })));
    await openBotPanel(view);
    expect(element(view, ".bot-panel").getAttribute("data-bot-section")).toBe("info");
    expect(view.baseElement.querySelector(".computer")).toBeNull();
    flush(() => fireEvent.click(element(view, ".bot-panel .page__back")));
    await waitFor(() => expect(view.container.querySelector(".chat__name")).toBeTruthy());
    expect(view.getByRole("tab", { name: "Library" }).getAttribute("aria-selected")).toBe("true");
    expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe("Keep this draft");
  });

  it("says the placeholder in the reader's language", async () => {
    desktop();
    flush(() => setLocale("zh-CN"));
    const view = await inspectComputer();
    expect(element(view, "#computer-panel-title").textContent).toBe("电脑");
    const machine = element(view, ".computer__machine-row");
    expect(machine.querySelector(".computer__machine-note")?.textContent).toBe("本机屏幕不可用。");
    expect(machine.textContent).toContain("Workstation");
    expect(machine.textContent).toContain("在线");
    expect(fact(view, "屏幕")).toBe("本机屏幕不可用。");
    expect(view.baseElement.querySelector(".computer__note")).toBeNull();
    expect(fact(view, "名称")).toBe("Workstation");
    expect(fact(view, "类型")).toBe("本地电脑");
    expect(fact(view, "共享方式")).toBe("共享");
    expect(view.getByText("详情")).toBeTruthy();
    expect(view.getByRole("tab", { name: "活动" }).getAttribute("aria-selected")).toBe("true");
    expect(fact(view, "工作目录")).toBe("/w");
  });

  it("derives the Chat plan count from one shared rule across roster, activity, and panel", async () => {
    planProgressHook.override = (entries) => ({ done: entries.length, total: entries.length });
    try {
      workingChat("r1");
      desktop();
      const view = await openChat();
      await openComputerPanel(view);
      record("neha.run.started", {
        chat: "h1",
        run: "r1",
        bot: "b1",
        command: "c1",
        message: "m1",
      });
      await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
      record("neha.run.planned", {
        run: "r1",
        step: 1,
        call: "call1",
        entries: [
          { title: "Read the report", state: "done" },
          { title: "Write the summary", state: "doing" },
        ],
      });

      await waitFor(() => expect(stateText(view)).toBe("Write the summary"));
      flush(() => fireEvent.click(element(view, "button.computer__ongoing")));
      await waitFor(() =>
        expect(element(view, ".plan-peek__progress").textContent).toBe("2 of 2 done"),
      );
      expect(element(view, ".activity__title").textContent).toBe("Write the summary · 2/2");
      const states = Array.from(view.container.querySelectorAll(".roster__state")).map(
        (state) => state.textContent ?? "",
      );
      expect(states).toContain("Working 2/2");
    } finally {
      planProgressHook.override = null;
    }
  });
});
