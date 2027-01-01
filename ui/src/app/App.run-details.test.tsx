// The Run details reader: reachable by default from a Bot reply, an activity
// row, or Recent runs, and closed without losing the surface below.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Group, Message } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { runListItem, runTraceResult, space } from "@/test/fakeSpace";
import {
  desktop,
  element,
  mobile,
  openBotPanel,
  openBotTab,
  openChat,
  openComputerPanel,
  openSettingsSection,
  record,
  renderApp,
  rosterRow,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function reply(overrides: Partial<Message> = {}): Message {
  return {
    id: "m2",
    chat: space.chat.id,
    author: { kind: "bot", id: space.bot.id },
    acting: space.account.id,
    text: "Done.",
    at: "2026-01-01T00:00:01.000Z",
    seq: "2",
    run: "r1",
    file: null,
    run_summary: { run: "r1", action_count: 1, has_reasoning: false, has_details: true },
    ...overrides,
  };
}

function inspectionFrames() {
  return space.frames.filter((frame) =>
    ["run_list", "run_trace", "run_item_detail"].includes(frame.name),
  );
}

async function openReplyProcess(view: Awaited<ReturnType<typeof openChat>>) {
  const trigger = await view.findByRole("button", { name: "Message actions" });
  flush(() => fireEvent.click(trigger));
  const item = await screen.findByRole("menuitem", { name: /View process/ });
  flush(() => fireEvent.click(item));
  return { trigger, item };
}

function groupFixture(): Group {
  return {
    id: "g1",
    owner: space.account.id,
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: space.account.id }, role: "manage" }],
    status: "idle",
    active_runs: [],
  };
}

function parentAndChildTraces() {
  const child = runListItem({ run: "r2", message: "m2", reply: "m3" });
  space.runTraces.r1 = runTraceResult(runListItem(), { subagents: [child] });
  space.runTraces.r2 = runTraceResult(child);
}

describe("App Run details", () => {
  it("offers the reply entry by default and keeps no run-details preference in Settings", async () => {
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();
    expect(view.getByRole("button", { name: "Message actions" })).toBeTruthy();
    expect(inspectionFrames()).toEqual([]);
    await openSettingsSection(view, "Preferences", "preferences");
    expect(view.baseElement.querySelector('input[name="run_details"]')).toBeNull();
    expect(localStorage.getItem("neha.run_details")).toBeNull();
    expect(space.frames.some((frame) => frame.name === "preference_set")).toBe(false);
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.getByRole("button", { name: "Message actions" })).toBeTruthy());
  });

  it("shows the reply entry and Recent runs without reading a Run until asked", async () => {
    space.messages = [reply()];
    space.runList = [runListItem()];
    const view = await openChat();

    expect(view.getByRole("button", { name: "Message actions" })).toBeTruthy();
    expect(inspectionFrames()).toEqual([]);
    await openBotPanel(view);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".bot-recent-runs__row")).toBeTruthy(),
    );
    expect(inspectionFrames()).toEqual([
      { name: "run_list", args: { bot: "b1", limit: 1 } },
      { name: "run_list", args: { bot: "b1", limit: 20 } },
    ]);
  });

  it("shows a reply entry only when its Run has something to read", async () => {
    space.messages = [
      reply({
        id: "m2",
        seq: "2",
        text: "Hello.",
        run_summary: { run: "r1", action_count: 0, has_reasoning: false, has_details: false },
      }),
      reply({ id: "m3", seq: "3", text: "I checked the files." }),
    ];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();

    const withoutRun = element<HTMLElement>(view, '[data-message="m2"]');
    const withRun = element<HTMLElement>(view, '[data-message="m3"]');
    const withoutTrigger = within(withoutRun).getByRole("button", { name: "Message actions" });
    flush(() => fireEvent.click(withoutTrigger));
    expect(await screen.findByRole("menuitem", { name: "Copy Markdown" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: /View process/ })).toBeNull();
    flush(() => fireEvent.click(withoutTrigger));

    const trigger = within(withRun).getByRole("button", { name: "Message actions" });
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    const process = await screen.findByRole("menuitem", { name: "View process · 1 action" });
    expect(process.getAttribute("title")).toBeNull();
    flush(() => fireEvent.click(process));
    await waitFor(() =>
      expect(element(view, ".run-details__title").textContent).toBe("Work details"),
    );
    expect(inspectionFrames()).toEqual([
      { name: "run_trace", args: { run: "r1", direction: "backward", limit: 20 } },
    ]);

    flush(() => fireEvent.click(element(view, ".run-details__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("opens the same reader from an expanded ActivityCard", async () => {
    space.messages = [reply()];
    space.runs.r1 = {
      status: "cancelled",
      steps: [{ index: 1, tool_calls: 1 }],
      actions: [{ id: "act1", step: 1, tool: "shell", status: "succeeded" }],
    };
    space.statuses[space.chat.id] = "failed";
    space.activeRuns[space.chat.id] = null;
    space.runTraces.r1 = runTraceResult(runListItem({ status: "cancelled" }));
    const view = await openChat();
    await waitFor(() => expect(view.baseElement.querySelector(".activity--stopped")).toBeTruthy());
    expect(view.baseElement.querySelector(".activity__view-full")).toBeNull();

    flush(() => fireEvent.click(element(view, ".activity__head")));
    const trigger = element<HTMLButtonElement>(view, ".activity__view-full");
    expect(trigger.textContent).toBe("View full process →");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(view.baseElement.querySelector(".activity--stopped")).toBeTruthy();
  });

  it("places Recent runs between the current Run and Usage and opens a row", async () => {
    space.groups = [groupFixture()];
    space.runList = [
      runListItem({ run: "r1", duration_ms: 1_000 }),
      runListItem({ run: "r2", chat: "g1", origin: "user", duration_ms: 65_000 }),
      runListItem({ run: "r3", origin: "automation", action_count: 4 }),
    ];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "activity");
    await waitFor(() => expect(view.baseElement.querySelector(".bot-recent-runs")).toBeTruthy());

    const headings = Array.from(
      view.baseElement.querySelectorAll(".bot-panel .bot-section > h2"),
    ).map((heading) => heading.textContent);
    expect(headings).toEqual(["Current work", "Recent work", "Usage"]);
    expect(inspectionFrames()).toEqual([
      { name: "run_list", args: { bot: "b1", limit: 1 } },
      { name: "run_list", args: { bot: "b1", limit: 20 } },
    ]);
    const rows = Array.from(view.baseElement.querySelectorAll(".bot-recent-runs__row"));
    expect(rows.map((row) => row.querySelector(".bot-recent-runs__title")?.textContent)).toEqual([
      "Chat",
      "Group",
      "Automation",
    ]);
    expect(
      rows.map((row) => row.querySelector('[role="img"]')?.getAttribute("aria-label")),
    ).toEqual(["Completed", "Completed", "Completed"]);
    expect(rows[0]?.textContent).toContain("1s");
    expect(rows[1]?.textContent).toContain("1m");
    expect(rows[2]?.textContent).toContain("Chat");
    expect(rows[0]?.querySelector(".bot-recent-runs__chev svg")).toBeTruthy();

    const trigger = rows[0] as HTMLButtonElement;
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(view.baseElement.querySelector(".bot-panel")).toBeTruthy();
    expect(view.baseElement.querySelector(".bot-recent-runs")).toBeTruthy();
    flush(() => fireEvent.click(element(view, ".run-details__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("loads an older Recent runs page with before_seq", async () => {
    space.runListPages[""] = {
      runs: [runListItem({ run: "r1" })],
      next_cursor: "older",
    };
    space.runListPages.older = { runs: [runListItem({ run: "r2" })] };
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".bot-recent-runs__row")).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, ".bot-recent-runs__more")));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".bot-recent-runs__row")).toHaveLength(2),
    );
    expect(inspectionFrames()).toEqual([
      { name: "run_list", args: { bot: "b1", limit: 1 } },
      { name: "run_list", args: { bot: "b1", limit: 20 } },
      { name: "run_list", args: { bot: "b1", limit: 20, before_seq: "older" } },
    ]);
  });

  it("reads Recent runs only when Usage & runs is opened", async () => {
    const recentFrames = () =>
      inspectionFrames().filter(
        (frame) => (frame.args as { limit?: number } | undefined)?.limit === 20,
      );
    space.runList = [runListItem()];
    const view = await openChat();
    expect(recentFrames()).toEqual([]);
    await openBotPanel(view);
    expect(recentFrames()).toEqual([]);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".bot-recent-runs__row")).toBeTruthy(),
    );
    expect(recentFrames()).toHaveLength(1);
    await openBotTab(view, "info");
    expect(view.baseElement.querySelector(".bot-recent-runs")).toBeNull();
    expect(recentFrames()).toHaveLength(1);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".bot-recent-runs__row")).toBeTruthy(),
    );
    expect(recentFrames()).toHaveLength(2);
  });

  it("keeps a failed Recent runs read recoverable with Retry", async () => {
    space.refuse.run_list = new Error("the Space said no");
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".bot-recent-runs__error")).toBeTruthy(),
    );
    space.refuse.run_list = null;
    space.runList = [runListItem()];
    flush(() => fireEvent.click(element(view, ".bot-recent-runs__retry")));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".bot-recent-runs__row")).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".bot-recent-runs__error")).toBeNull();
  });

  it("keeps the Chat's scroll and restores focus after Close", async () => {
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();
    const stream = element<HTMLElement>(view, ".chat__stream");
    stream.scrollTop = 240;
    const trigger = await view.findByRole("button", { name: "Message actions" });
    trigger.focus();
    const historyLength = history.length;
    flush(() => fireEvent.click(trigger));
    const process = await screen.findByRole("menuitem", { name: /View process/ });
    flush(() => fireEvent.click(process));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(history.length).toBe(historyLength);
    flush(() => fireEvent.click(element(view, ".run-details__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(element(view, ".chat__stream")).toBe(stream);
    expect(stream.scrollTop).toBe(240);
    expect(document.activeElement).toBe(trigger);
  });

  it("opens as a modal card over the whole app and leaves the covered app inert", async () => {
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    space.extraBots.push(space.otherBot);
    const view = await openChat();
    await openReplyProcess(view);
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    // The card is portaled over the whole app, with a full-window scrim; the
    // Chat and the Roster stay mounted beneath it but take no keyboard.
    const card = element<HTMLElement>(view, ".run-details");
    expect(card.closest(".run-details-layer")).toBeTruthy();
    expect(element(view, ".main").contains(card)).toBe(false);
    expect(element(view, ".roster")).toBeTruthy();
    expect(view.baseElement.querySelector("[data-speech-state]")).toBeTruthy();
    // The whole rendered app (Chat and Roster together) sits inside the inert
    // container beneath the portal layer.
    expect(view.container.inert).toBe(true);
    flush(() => fireEvent.click(element(view, ".run-details__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(view.container.inert).toBe(false);
  });

  it("dismisses the old reader when the Roster opens another Chat", async () => {
    history.replaceState(null, "", "/");
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    space.extraBots.push(space.otherBot);
    const view = await openChat();
    await openReplyProcess(view);
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());

    // Another Bot is an explicit navigation beneath the reader: its Run belongs
    // to the Chat being left, so the reader leaves with it.
    const other = rosterRow(view, "Quill");
    if (!other) throw new Error("no other Bot row");
    flush(() => fireEvent.click(other));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(rosterRow(view, "Quill")?.classList.contains("is-active")).toBe(true);
  });

  it("uses phone history for Back and Forward without losing the Bot panel", async () => {
    history.replaceState(null, "", "/");
    mobile();
    space.runList = [runListItem()];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await openBotPanel(view);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".bot-recent-runs__row")).toBeTruthy(),
    );
    const body = element<HTMLElement>(view, ".bot-panel .page__body");
    body.scrollTop = 180;
    const trigger = element<HTMLButtonElement>(view, ".bot-recent-runs__row");
    trigger.focus();
    const before = history.length;
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(history.length).toBe(before + 1);
    expect(history.state?.nehaRunDetails).toBe("r1");
    expect(history.state?.nehaDialog).toBe(true);

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(view.baseElement.querySelector(".bot-panel")).toBeTruthy();
    expect(element(view, ".bot-panel .page__body")).toBe(body);
    expect(body.scrollTop).toBe(180);
    expect(document.activeElement).toBe(trigger);
    expect(element(view, ".bot-panel").getAttribute("data-bot-section")).toBe("activity");

    history.forward();
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(history.length).toBe(before + 1);
    flush(() => fireEvent.click(element(view, ".run-details__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(history.state?.nehaRunDetails).toBeUndefined();
    expect(history.state?.nehaDialog).toBeUndefined();
  });

  it("opens a Subagent run and returns to its parent reader", async () => {
    space.messages = [reply()];
    parentAndChildTraces();
    const view = await openChat();
    const { trigger } = await openReplyProcess(view);
    await waitFor(() => expect(element(view, '[data-run-details-subagent="r2"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-run-details-subagent="r2"]')));
    await waitFor(() =>
      expect(inspectionFrames().filter((frame) => frame.name === "run_trace")).toHaveLength(2),
    );
    expect(view.baseElement.querySelector('[data-run-details-subagent="r2"]')).toBeNull();
    // The child Run offers Back to its parent; the root card does not.
    const childBack = element<HTMLButtonElement>(view, "[data-run-details-back]");
    expect(childBack.getAttribute("aria-label")).toBe("Back");
    flush(() => fireEvent.click(childBack));
    await waitFor(() => expect(element(view, '[data-run-details-subagent="r2"]')).toBeTruthy());
    expect(view.baseElement.querySelector("[data-run-details-back]")).toBeNull();
    // The parent remounts, so its stable Close is the focus fallback for the
    // child row's disconnected node.
    const parentClose = element(view, ".run-details__close");
    expect(document.activeElement).toBe(parentClose);
    flush(() => fireEvent.click(parentClose));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("keeps one phone history entry while moving between parent and Subagent", async () => {
    history.replaceState(null, "", "/");
    mobile();
    space.messages = [reply()];
    parentAndChildTraces();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.baseElement.querySelector('[data-message="m2"]')).toBeTruthy());
    const article = element<HTMLElement>(view, '[data-message="m2"]');
    const trigger = within(article).getByRole("button", { name: /message actions:/i });
    flush(() => fireEvent.click(trigger));
    const more = await screen.findByRole("menuitem", { name: "More actions" });
    flush(() => fireEvent.click(more));
    const process = await screen.findByRole("menuitem", { name: /View process/ });
    flush(() => fireEvent.click(process));
    await waitFor(() => expect(element(view, '[data-run-details-subagent="r2"]')).toBeTruthy());
    const before = history.length;
    flush(() => fireEvent.click(element(view, '[data-run-details-subagent="r2"]')));
    await waitFor(() =>
      expect(inspectionFrames().filter((frame) => frame.name === "run_trace")).toHaveLength(2),
    );
    expect(history.length).toBe(before);
    expect(history.state?.nehaRunDetails).toBe("r2");
    expect(history.state?.nehaDialog).toBe(true);
    flush(() => fireEvent.click(element(view, "[data-run-details-back]")));
    await waitFor(() => expect(element(view, '[data-run-details-subagent="r2"]')).toBeTruthy());
    expect(history.length).toBe(before);
    expect(history.state?.nehaRunDetails).toBe("r1");
    expect(history.state?.nehaDialog).toBe(true);
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("names the preference and recent-run states in Chinese", async () => {
    flush(() => setLocale("zh-CN"));
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();
    const trigger = await view.findByRole("button", { name: "消息操作" });
    flush(() => fireEvent.click(trigger));
    const process = await screen.findByRole("menuitem", { name: "查看过程 · 1 个操作" });
    expect(process.getAttribute("aria-label")).toBe("查看过程 · 1 个操作");
    flush(() => fireEvent.click(trigger));
    await openBotPanel(view);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(element(view, "#bot-recent-runs-title").textContent).toBe("最近运行"),
    );
    expect(view.getByText("还没有工作记录。")).toBeTruthy();
    expect(view.getByText("Bot 工作时会在它的聊天里显示进度。")).toBeTruthy();
  });

  it("opens the current work from the activity panel and returns with its position and draft", async () => {
    desktop();
    space.messages = [
      {
        id: "m1",
        chat: space.chat.id,
        author: { kind: "user", id: space.account.id },
        acting: null,
        text: "please work",
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: null,
        file: null,
      },
    ];
    space.runTraces.r1 = runTraceResult(runListItem({ run: "r1", status: "running" }));
    const view = await openChat();
    await openComputerPanel(view);
    record("neha.run.started", {
      chat: "h1",
      run: "r1",
      bot: "b1",
      command: "c1",
      message: "m1",
    });
    const trigger = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLButtonElement>("button.computer__ongoing");
      if (!found) throw new Error("no current-work row");
      return found;
    });
    expect(trigger.querySelector(".computer__ongoing-title")?.textContent).toBe("Working");

    const sidebar = element<HTMLElement>(view, ".computer");
    sidebar.scrollTop = 120;
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Keep this draft" } }));
    trigger.focus();
    const historyLength = history.length;
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(element(view, ".run-details").getAttribute("data-run-details")).toBe("r1");
    expect(history.length).toBe(historyLength);

    flush(() => fireEvent.click(element(view, ".run-details__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(view.baseElement.querySelector(".computer")).toBe(sidebar);
    expect(view.baseElement.querySelector(".computer__ongoing")).toBeTruthy();
    expect(sidebar.scrollTop).toBe(120);
    expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe("Keep this draft");
    expect(element(view, '.computer [role="tab"][aria-selected="true"]').textContent).toBe(
      "Activity",
    );
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("opens the plan quick look from the activity panel and returns through its Run details", async () => {
    desktop();
    space.messages = [
      {
        id: "m1",
        chat: space.chat.id,
        author: { kind: "user", id: space.account.id },
        acting: null,
        text: "please work",
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: "r1",
        file: null,
      },
    ];
    space.runs["r1"] = { status: "running" };
    space.runTraces.r1 = runTraceResult(runListItem({ run: "r1", status: "running" }));
    const view = await openChat();
    await openComputerPanel(view);
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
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
    const trigger = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLButtonElement>("button.computer__ongoing");
      if (!found) throw new Error("no current-work row");
      return found;
    });
    expect(trigger.querySelector(".computer__ongoing-title")?.textContent).toBe("Write the report");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(view.baseElement.querySelector(".plan-peek")).toBeTruthy());
    expect(view.baseElement.querySelector(".run-details")).toBeNull();
    expect(view.baseElement.querySelectorAll(".dialog")).toHaveLength(1);
    expect(inspectionFrames().filter((frame) => frame.name === "run_trace")).toHaveLength(0);
    expect(element(view, ".plan-peek__progress").textContent).toBe("1 of 3 done");

    // The Run's own trace opens over the plan in the same card and reads once.
    flush(() => fireEvent.click(element(view, "[data-plan-peek-view]")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(view.baseElement.querySelector(".plan-peek")).toBeNull();
    expect(view.baseElement.querySelectorAll(".dialog")).toHaveLength(1);
    expect(element(view, ".run-details").getAttribute("data-run-details")).toBe("r1");
    await waitFor(() =>
      expect(inspectionFrames().filter((frame) => frame.name === "run_trace")).toHaveLength(1),
    );

    flush(() => fireEvent.click(element(view, "[data-run-details-back]")));
    await waitFor(() => expect(view.baseElement.querySelector(".plan-peek")).toBeTruthy());
    expect(view.baseElement.querySelector(".run-details")).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(view.baseElement.querySelector("[data-plan-peek-view]")),
    );

    flush(() => fireEvent.click(element(view, ".plan-peek .dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".plan-peek")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("drops a late last-Run answer when the roster moves to another Bot", async () => {
    desktop();
    space.extraBots.push(space.otherBot);
    space.runList = [
      runListItem({ run: "r1", bot: "b1", title: "Scout work" }),
      runListItem({ run: "r2", bot: "b2", chat: "h2", message: "m9", title: "Quill work" }),
    ];
    const release = space.holdCommand("run_list");
    const view = await openChat();
    await openComputerPanel(view);
    await waitFor(() => expect(space.holds.run_list).toHaveLength(0));

    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    await waitFor(() =>
      expect(element(view, ".computer__ongoing-title").textContent).toBe("Quill work"),
    );
    expect(space.frames.filter((frame) => frame.name === "run_list")).toEqual([
      { name: "run_list", args: { bot: "b2", limit: 1 } },
    ]);

    release();
    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "run_list")).toHaveLength(2),
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    flush();
    expect(element(view, ".computer__ongoing-title").textContent).toBe("Quill work");
  });
});
