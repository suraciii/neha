// Automations across the app: the Bot details preview and Chat sidebar show a
// light status preview, and the Automations page is the one place they are
// managed (pause, resume, run now, history, delete, and Chat drafts).

import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Chat } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { space, standingFireOf, standingWorkOf } from "@/test/fakeSpace";
import {
  desktop,
  drain,
  element,
  openBotPanel,
  openBotTab,
  openChat,
  openComputerPanel,
  record,
  rosterRow,
  useView,
  type View,
} from "@/test/view";
import { chooseWorkspace, workspaceTrigger } from "@/test/workspace";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

function previewRow(view: View, work = "sw1"): HTMLElement {
  return element(view, `[data-standing-work="${work}"]`);
}

function automationRow(view: View, work = "sw1"): HTMLElement {
  return element(view, `.automations-page__row[data-work="${work}"]`);
}

function actionIn(container: HTMLElement, text: string): HTMLButtonElement {
  const found = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).find(
    (button) => button.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} action`);
  return found;
}

function switchIn(container: HTMLElement): HTMLInputElement {
  const found = container.querySelector<HTMLInputElement>("input[role='switch']");
  if (!found) throw new Error("no switch");
  return found;
}

function menuTrigger(container: HTMLElement): HTMLButtonElement {
  const trigger = container.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) throw new Error("no actions menu");
  return trigger;
}

function menuAction(container: HTMLElement, text: string): HTMLButtonElement {
  const trigger = menuTrigger(container);
  if (trigger.getAttribute("aria-expanded") !== "true") {
    flush(() => fireEvent.click(trigger));
  }
  const found = Array.from(
    document.querySelectorAll<HTMLButtonElement>(".action-menu [role='menuitem']"),
  ).find((known) => known.textContent?.trim() === text);
  if (!found) throw new Error(`no ${text} menu action`);
  return found;
}

function addedData(work: ReturnType<typeof standingWorkOf>) {
  return {
    work: work.work,
    bot: work.bot,
    conversation: work.conversation,
    creator: work.creator,
    name: work.name,
    trigger: work.trigger,
    prompt: work.prompt,
    time_zone: work.time_zone,
  };
}

async function openStanding(view: View): Promise<void> {
  await openBotPanel(view);
  await openBotTab(view, "standing");
  await waitFor(() => expect(element(view, ".standing-work")).toBeTruthy());
  await drain();
}

async function openAutomations(view: View): Promise<HTMLElement> {
  await chooseWorkspace(view, "Automations");
  return waitFor(() => element<HTMLElement>(view, ".automations-page"));
}

describe("Automations previews", () => {
  useView();

  it("previews only the active Bot's schedule counts and statuses without reading run history", async () => {
    desktop();
    space.chats = [space.chat, space.otherChat];
    space.standingWork = [
      standingWorkOf({ name: "Morning digest" }),
      standingWorkOf({
        work: "sw2",
        bot: space.otherBot.id,
        conversation: space.otherChat.id,
        name: "Evening digest",
        paused: true,
      }),
    ];
    const view = await openChat();
    openComputerPanel(view);
    await waitFor(() =>
      expect(element(view, ".computer__schedule-summary").textContent).toBe("1 active"),
    );
    expect(space.asked).not.toContain("standing_work_history");
    flush(() => fireEvent.click(rosterRow(view, space.otherBot.name)));
    await waitFor(() =>
      expect(element(view, ".computer__schedule-summary").textContent).toBe("1 paused"),
    );
    expect(space.asked).not.toContain("standing_work_history");
  });

  it("rechecks the preview if a removal arrives before the list and Space settings settle", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    const release = space.holdCommand("space_settings");
    try {
      flush(() => fireEvent.click(element(view, ".chat__name")));
      await waitFor(() => expect(space.asked).toContain("standing_work_list"));
      await drain();
      space.standingWork = [];
      record("neha.standing_work.removed", { work: "sw1" });
    } finally {
      release();
    }
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "standing_work_list")).toHaveLength(2),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".computer__schedule-summary")).toBeNull(),
    );
  });

  it("starts a new scheduled task in the composer without replacing or sending a draft", async () => {
    desktop();
    const view = await openChat();
    openComputerPanel(view);
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Keep my notes" } }));
    const create = await view.findByRole("button", { name: "New scheduled task" });
    flush(() => fireEvent.click(create));
    await waitFor(() => expect(input.value).toContain("Keep my notes\nSet up a schedule"));
    expect(document.activeElement).toBe(input);
    expect(space.asked).not.toContain("chat_send");
  });

  it("opens the Automations page from the Chat sidebar's manage entry", async () => {
    desktop();
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    openComputerPanel(view);
    const manage = await view.findByRole("button", { name: "Manage in Automations" });
    flush(() => fireEvent.click(manage));
    await waitFor(() => expect(element(view, ".automations-page")).toBeTruthy());
    expect(view.container.querySelector(".computer__schedule")).toBeNull();
  });

  it("shows a Bot's Automation status in the Bot details preview", async () => {
    space.standingWork = [
      standingWorkOf(),
      standingWorkOf({
        work: "sw2",
        name: "Weekdays",
        paused: true,
        trigger: {
          kind: "schedule",
          weekly: { weekdays: ["mon", "wed", "fri"], time: "08:30" },
        },
      }),
      standingWorkOf({
        work: "sw3",
        name: "One-off",
        done: true,
        next_due: null,
        trigger: { kind: "schedule", at: "2026-01-05T14:30:00.000Z" },
        time_zone: "America/New_York",
      }),
      standingWorkOf({ work: "sw4", name: "Retrying", failures: 3 }),
    ];
    const view = await openChat();
    await openStanding(view);
    expect(element(view, ".standing-work__summary").textContent).toBe(
      "1 active · 1 paused · 1 failing · 1 completed",
    );
    expect(previewRow(view).textContent).toBe("Weekly reportActive");
    expect(previewRow(view, "sw2").textContent).toBe("WeekdaysPaused");
    expect(previewRow(view, "sw3").textContent).toBe("One-offCompleted");
    expect(previewRow(view, "sw4").textContent).toBe("Retrying3 consecutive failures");
    // A preview carries no per-row management controls.
    expect(view.container.querySelector(".standing-work input[role='switch']")).toBeNull();
    expect(
      view.container.querySelector(".standing-work__preview a, .standing-work button"),
    ).toBeTruthy();

    flush(() => setLocale("zh-CN"));
    expect(previewRow(view, "sw2").textContent).toContain("已暂停");
  });

  it("opens the Automations page from the Bot details preview", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    await openStanding(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Manage in Automations" })));
    await waitFor(() => expect(element(view, ".automations-page")).toBeTruthy());
    expect(view.container.querySelector(".bot-panel")).toBeNull();
  });

  it("shows the empty state in English and Chinese", async () => {
    const view = await openChat();
    await openStanding(view);
    expect(element(view, ".standing-work").textContent).toContain(
      "Generate a report every Friday afternoon",
    );
    expect(element(view, ".standing-work").textContent).toContain(
      "Watch this command and tell me when it changes",
    );

    flush(() => setLocale("zh-CN"));
    expect(element(view, ".standing-work").textContent).toContain("每周五下午生成报告");
    expect(element(view, ".standing-work").textContent).toContain("盯着这条命令，变了告诉我");
  });

  it("shows the Space-wide pause notice and follows SpaceUpdated", async () => {
    space.standingWork = [standingWorkOf()];
    space.standingWorkPaused = true;
    const view = await openChat();
    await openStanding(view);
    expect(element(view, ".standing-work").textContent).toContain(
      "An admin has paused all Automations in this Space.",
    );

    space.standingWorkPaused = false;
    record("neha.space.updated", { welcome_bot: true, standing_work_paused: false });
    await waitFor(() =>
      expect(element(view, ".standing-work").textContent).not.toContain(
        "An admin has paused all Automations in this Space.",
      ),
    );
  });

  it("offers no automation settings or preview for an older Space", async () => {
    desktop();
    space.standingWorkSupported = false;
    const view = await openChat();
    expect(view.queryByRole("button", { name: "New scheduled task" })).toBeNull();
    await openBotPanel(view);
    flush(() => fireEvent.click(element(view, "[data-bot-advanced]")));
    expect(view.container.querySelector("[data-bot-tab='standing']")).toBeNull();
    expect(space.asked).not.toContain("standing_work_list");
  });

  it("updates the preview when a Standing Work event arrives", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    await openStanding(view);
    expect(previewRow(view).textContent).toContain("Weekly report");

    space.standingWork = [standingWorkOf({ name: "Daily summary" })];
    record("neha.standing_work.updated", { work: "sw1", name: "Daily summary" });
    await waitFor(() => expect(previewRow(view).textContent).toContain("Daily summary"));
  });

  it("accepts added events only for the Bot whose panel is open", async () => {
    space.standingWork = [];
    const view = await openChat();
    await openStanding(view);

    const mine = standingWorkOf({ work: "sw1", bot: "b1", name: "Scout's work" });
    space.standingWork = [mine];
    record("neha.standing_work.added", addedData(mine));
    await waitFor(() => expect(previewRow(view, "sw1").textContent).toContain("Scout's work"));

    const other = standingWorkOf({ work: "sw2", bot: "b2", name: "Quill's work" });
    space.standingWork = [mine, other];
    record("neha.standing_work.added", addedData(other));
    await drain();

    expect(view.container.querySelectorAll("[data-standing-work]")).toHaveLength(1);
    expect(view.container.querySelector("[data-standing-work='sw2']")).toBeNull();
  });
});

describe("Automations page", () => {
  useView();

  it("shows each schedule and Watcher semantics", async () => {
    space.standingWork = [
      standingWorkOf(),
      standingWorkOf({
        work: "sw2",
        name: "Weekdays",
        paused: true,
        trigger: {
          kind: "schedule",
          weekly: { weekdays: ["mon", "wed", "fri"], time: "08:30" },
        },
      }),
      standingWorkOf({
        work: "sw3",
        name: "One-off",
        done: true,
        next_due: null,
        trigger: { kind: "schedule", at: "2026-01-05T14:30:00.000Z" },
        time_zone: "America/New_York",
      }),
      standingWorkOf({ work: "sw4", name: "Retrying", failures: 3 }),
      standingWorkOf({
        work: "sw5",
        name: "Watcher",
        creator: "u2",
        trigger: { kind: "watch", command: "git status --short", every_seconds: 900 },
      }),
    ];
    const view = await openChat();
    const page = await openAutomations(view);
    await waitFor(() => expect(automationRow(view).textContent).toContain("Weekly report"));

    expect(automationRow(view).textContent).toContain("Every day at 09:00");
    expect(automationRow(view).textContent).toContain("Enabled");
    expect(automationRow(view, "sw2").textContent).toContain(
      "Every Monday, Wednesday and Friday at 08:30",
    );
    expect(automationRow(view, "sw2").textContent).toContain("Paused");
    expect(automationRow(view, "sw3").textContent).toContain("Once at");
    expect(automationRow(view, "sw3").textContent).toContain("Completed");
    expect(automationRow(view, "sw4").textContent).toContain("3 consecutive failures");
    expect(automationRow(view, "sw5").textContent).toContain(
      "Every 15 minutes, watching git status --short",
    );
    expect(automationRow(view, "sw5").textContent).toContain(
      "Run now checks the command once. Work starts only if its output or exit code changes.",
    );

    flush(() => setLocale("zh-CN"));
    expect(automationRow(view).textContent).toContain("每天 09:00");
    expect(automationRow(view, "sw2").textContent).toContain("已暂停");
    expect(page).toBeTruthy();
  });

  it("sends Pause, Resume, Run now, History, and confirmed Delete commands", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    await openAutomations(view);
    const row = () => automationRow(view);
    await waitFor(() => expect(row().textContent).toContain("Weekly report"));

    flush(() => fireEvent.click(switchIn(row())));
    await waitFor(() => expect(row().textContent).toContain("Paused"));
    expect(space.standingUpdates).toEqual([{ work: "sw1", paused: true }]);
    await waitFor(() => expect(switchIn(row()).disabled).toBe(false));

    flush(() => fireEvent.click(switchIn(row())));
    await waitFor(() => expect(row().textContent).toContain("Enabled"));
    expect(space.standingUpdates[1]).toEqual({ work: "sw1", paused: false });
    await waitFor(() => expect(actionIn(row(), "Run now").disabled).toBe(false));

    flush(() => fireEvent.click(actionIn(row(), "Run now")));
    await waitFor(() => expect(space.standingRuns).toEqual(["sw1"]));
    await waitFor(() => expect(actionIn(row(), "Run now").disabled).toBe(false));

    expect(space.standingHistoryReads).toEqual([]);
    flush(() => fireEvent.click(menuAction(row(), "History")));
    await waitFor(() => expect(element(view, "[data-automations-history='sw1']")).toBeTruthy());
    expect(space.standingHistoryReads).toContainEqual({ work: "sw1", limit: 20 });

    flush(() => fireEvent.click(menuAction(row(), "Delete")));
    expect(space.standingRemoves).toEqual([]);
    expect(row().textContent).toContain("Delete Weekly report? This cannot be undone.");
    flush(() => fireEvent.click(actionIn(row(), "Confirm delete")));
    await waitFor(() => expect(space.standingRemoves).toEqual(["sw1"]));
    await waitFor(() => expect(view.container.querySelector("[data-work='sw1']")).toBeNull());
  });

  it("lets a conversation member read history without run results", async () => {
    space.account.role = "member";
    space.account.is_admin = false;
    space.users = [
      { id: "u1", display_name: "Ada", role: "member", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
      { id: "u3", display_name: "Linus", role: "member", authenticator: false },
    ];
    space.sharedBot.access = { kind: "named", users: ["u1"] };
    space.extraBots = [space.sharedBot];
    space.chats = [space.chat, { id: "h4", owner: "u1", bot: "b4" } as unknown as Chat];
    space.standingWork = [
      standingWorkOf({
        bot: "b4",
        conversation: "h4",
        creator: "u2",
        can_manage: undefined,
      }),
    ];
    space.standingHistory.sw1 = [
      standingFireOf({
        outcome: { kind: "started", run: "sr1" },
        run_status: undefined,
        run_error: undefined,
      }),
    ];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));
    await openAutomations(view);
    const row = await waitFor(() => automationRow(view));

    expect(row.querySelector("input[role='switch']")).toBeNull();
    expect(actionIn(row, "Open Bot")).toBeTruthy();
    expect(menuAction(row, "History").disabled).toBe(false);
    expect(
      [...document.querySelectorAll<HTMLButtonElement>(".action-menu [role='menuitem']")].some(
        (item) => item.textContent?.trim() === "Delete",
      ),
    ).toBe(false);
    flush(() => fireEvent.click(menuAction(row, "History")));
    await waitFor(() => expect(element(view, "[data-automations-history='sw1']")).toBeTruthy());
    const history = () => element(view, "[data-automations-history='sw1']");
    await waitFor(() => expect(history().textContent).toContain("Started"));
    expect(history().textContent).not.toContain("Run succeeded");
    expect(history().textContent).not.toContain("Run failed");
  });

  it("puts the keyboard on the first enabled menu action for a Watcher", async () => {
    space.account.role = "member";
    space.account.is_admin = false;
    space.users = [
      { id: "u1", display_name: "Ada", role: "member", authenticator: false },
      { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
    ];
    space.sharedBot.access = { kind: "named", users: ["u1"] };
    space.extraBots = [space.sharedBot];
    space.chats = [space.chat, { id: "h4", owner: "u1", bot: "b4" } as unknown as Chat];
    space.standingWork = [
      standingWorkOf({
        bot: "b4",
        conversation: "h4",
        creator: "u2",
        can_manage: undefined,
        trigger: { kind: "watch", command: "git status --short", every_seconds: 900 },
      }),
    ];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));
    await openAutomations(view);
    const row = await waitFor(() => automationRow(view));

    const trigger = menuTrigger(row);
    flush(() => fireEvent.click(trigger));
    await waitFor(() => {
      const first = document.querySelector<HTMLButtonElement>(".action-menu [role='menuitem']");
      if (!first) throw new Error("no menu item");
      expect(document.activeElement).toBe(first);
    });
    const history = menuAction(row, "History");
    fireEvent.keyDown(history, { key: "Escape" });
    await waitFor(() => expect(document.querySelector(".action-menu")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("keeps a history read failure inside the history view", async () => {
    space.standingWork = [standingWorkOf()];
    space.refuse.standing_work_history = new ProtocolError("internal", "history failed");
    const view = await openChat();
    await openAutomations(view);
    const row = await waitFor(() => automationRow(view));
    // Opening the page reads no history, so the page-level list stays clean.
    expect(space.standingHistoryReads).toEqual([]);
    flush(() => fireEvent.click(menuAction(row, "History")));
    const history = () =>
      view.container.querySelector<HTMLElement>("[data-automations-history='sw1']");
    await waitFor(() =>
      expect(history()?.textContent).toContain("The Space cannot complete this request."),
    );
    expect(view.container.querySelector(".automations-page .banner--error")).toBeNull();

    delete space.refuse.standing_work_history;
    space.standingHistory.sw1 = [standingFireOf()];
    flush(() => fireEvent.click(actionIn(history()!, "Try again")));
    await waitFor(() => expect(history()?.textContent).toContain("Run succeeded"));
  });

  it("renders all three outcomes and skip reasons", async () => {
    space.standingWork = [standingWorkOf()];
    space.standingHistory.sw1 = [
      standingFireOf({
        outcome: { kind: "started", run: "sr1", check: "check1" },
        run_status: "failed",
        run_error: "the Model was unavailable",
      }),
      standingFireOf({
        scheduled_at: "2026-01-08T08:00:00.000Z",
        outcome: { kind: "checked", run: "check2" },
        run_status: "succeeded",
      }),
      standingFireOf({
        scheduled_at: "2026-01-08T07:00:00.000Z",
        outcome: { kind: "skipped", reason: "active" },
        run_status: null,
      }),
      standingFireOf({
        scheduled_at: "2026-01-08T06:00:00.000Z",
        outcome: { kind: "skipped", reason: "paused" },
        run_status: null,
      }),
      standingFireOf({
        scheduled_at: "2026-01-08T05:00:00.000Z",
        outcome: { kind: "skipped", reason: "stale" },
        run_status: null,
      }),
      standingFireOf({
        scheduled_at: "2026-01-08T04:00:00.000Z",
        outcome: { kind: "skipped", reason: "throttled" },
        run_status: null,
      }),
      standingFireOf({
        scheduled_at: "2026-01-08T03:00:00.000Z",
        outcome: { kind: "started", run: "sr2" },
        run_status: "cancelled",
        run_error: "stopped by the creator",
      }),
    ];
    const view = await openChat();
    await openAutomations(view);
    const row = await waitFor(() => automationRow(view));
    flush(() => fireEvent.click(menuAction(row, "History")));
    await waitFor(() => expect(element(view, "[data-automations-history='sw1']")).toBeTruthy());

    const history = element(view, "[data-automations-history='sw1']");
    await waitFor(() => expect(history.textContent).toContain("7 shown"));
    expect(history.textContent).toContain("Started after the check found a change");
    expect(history.textContent).toContain("Checked; no change");
    expect(history.textContent).toContain("previous run is still active");
    expect(history.textContent).toContain("Automation is paused");
    expect(history.textContent).toContain("more than 24 hours ago");
    expect(history.textContent).toContain("Space's run limit was reached");
    expect(history.textContent).toContain("Run failed");
    expect(history.textContent).toContain("the Model was unavailable");
    expect(history.textContent).toContain("Run canceled");
    expect(history.textContent).toContain("stopped by the creator");
    expect(history.textContent).toContain("7 shown");
    const outcomes = [
      ...history.querySelectorAll(".automations-page__firing .automations-page__outcome"),
    ];
    expect(outcomes.length).toBeGreaterThan(0);
    expect(outcomes.every((badge) => badge.classList.contains("badge"))).toBe(true);
  });

  it("hides the pause switch on a completed Automation", async () => {
    space.standingWork = [
      standingWorkOf(),
      standingWorkOf({
        work: "sw3",
        name: "One-off",
        done: true,
        next_due: null,
        trigger: { kind: "schedule", at: "2026-01-05T14:30:00.000Z" },
        time_zone: "America/New_York",
      }),
    ];
    const view = await openChat();
    await openAutomations(view);
    await waitFor(() => expect(automationRow(view).textContent).toContain("Weekly report"));
    expect(switchIn(automationRow(view)).disabled).toBe(false);
    expect(automationRow(view, "sw3").querySelector("input[role='switch']")).toBeNull();
    expect(automationRow(view, "sw3").textContent).toContain("Completed");
  });

  it("shows the shared loading state while a history read is pending", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    await openAutomations(view);
    const row = await waitFor(() => automationRow(view));
    const release = space.holdCommand("standing_work_history");
    try {
      flush(() => fireEvent.click(menuAction(row, "History")));
      const history = element(view, "[data-automations-history='sw1']");
      await waitFor(() => expect(history.querySelector(".loading-state")).toBeTruthy());
      const loading = history.querySelector(".loading-state");
      expect(loading?.getAttribute("role")).toBe("status");
      expect(loading?.textContent).toContain("Loading history…");
    } finally {
      release();
    }
  });

  it("refreshes an open history when its Run finishes", async () => {
    space.standingWork = [standingWorkOf()];
    space.standingHistory.sw1 = [
      standingFireOf({
        outcome: { kind: "started", run: "sr1" },
        run_status: "running",
      }),
    ];
    const view = await openChat();
    await openAutomations(view);
    const row = await waitFor(() => automationRow(view));
    flush(() => fireEvent.click(menuAction(row, "History")));
    const history = () => element(view, "[data-automations-history='sw1']");
    await waitFor(() => expect(history().textContent).toContain("Run in progress"));

    space.standingHistory.sw1 = [
      standingFireOf({
        outcome: { kind: "started", run: "sr1" },
        run_status: "succeeded",
      }),
    ];
    record("neha.run.finished", { run: "sr1", status: "succeeded" });
    await waitFor(() => expect(history().textContent).toContain("Run succeeded"));
  });

  it("opens Ask Bot to change in the Bot's Chat with a named draft and composer focus", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    await openAutomations(view);
    const row = await waitFor(() => automationRow(view));

    flush(() => fireEvent.click(menuAction(row, "Ask Bot to change")));
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe(
        t("automations.draft.edit", { name: "Weekly report" }),
      ),
    );
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".composer__input")));
  });

  it("rolls a refused pause back and explains the refusal", async () => {
    space.standingWork = [standingWorkOf()];
    space.refuse.standing_work_update = new ProtocolError(
      "forbidden",
      "only the creator or owner may change this Standing Work",
    );
    const view = await openChat();
    await openAutomations(view);
    const row = await waitFor(() => automationRow(view));

    flush(() => fireEvent.click(switchIn(row)));
    await waitFor(() =>
      expect(element(view, ".automations-page").textContent).toContain(
        "This Space does not allow that change.",
      ),
    );
    expect(automationRow(view).textContent).toContain("Enabled");
    expect(switchIn(automationRow(view)).checked).toBe(true);
    expect(switchIn(automationRow(view)).disabled).toBe(false);
  });

  it("retries a refused Automations read with a read, not with a change", async () => {
    space.standingWork = [standingWorkOf()];
    space.refuse.standing_work_list = new Error("the Space failed");
    const view = await openChat();
    const page = await openAutomations(view);

    await waitFor(() => expect(page.querySelector(".banner--error")).toBeTruthy());
    expect(page.textContent).toContain("Could not read Automations.");
    expect(page.querySelector(".banner__retry")).toBeTruthy();
    expect(page.textContent).not.toContain("No Automations yet.");

    delete space.refuse.standing_work_list;
    const retry = page.querySelector<HTMLButtonElement>(".banner__retry");
    if (!retry) throw new Error("no read retry for Automations");
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(page.textContent).toContain("Weekly report"));
  });

  it("explains a refused Automation change without offering a read retry", async () => {
    space.standingWork = [standingWorkOf({ can_manage: true })];
    const view = await openChat();
    const page = await openAutomations(view);
    await waitFor(() => expect(page.textContent).toContain("Weekly report"));

    // A change the Space accepts re-reads the list, and this read is refused.
    space.refuse.standing_work_list = new Error("the Space failed");
    flush(() => fireEvent.click(switchIn(automationRow(view))));
    await waitFor(() => expect(page.textContent).toContain("Could not read Automations."));

    // A change the Space refuses, while the read failure still stands. The two
    // refusals name different things, so neither may speak for the other.
    space.refuse.standing_work_update = new ProtocolError(
      "forbidden",
      "only the creator or owner may change this Standing Work",
    );
    flush(() => fireEvent.click(switchIn(automationRow(view))));
    const changeRefusal = () =>
      [...page.querySelectorAll<HTMLElement>(".banner--error")].find((banner) =>
        banner.textContent?.includes("This Space does not allow that change."),
      );
    await waitFor(() => expect(changeRefusal()).toBeTruthy());
    // Reading the list again would not retry the change the User asked for.
    expect(changeRefusal()?.querySelector(".banner__retry")).toBeNull();
    expect(page.textContent).toContain("Weekly report");

    // Retrying the read answers the read alone. The refused change stays named
    // until the reader makes another change.
    delete space.refuse.standing_work_list;
    const retry = page.querySelector<HTMLButtonElement>(".banner__retry");
    if (!retry) throw new Error("no read retry for Automations");
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(page.textContent).not.toContain("Could not read Automations."));
    expect(changeRefusal()).toBeTruthy();
    expect(changeRefusal()?.querySelector(".banner__retry")).toBeNull();
  });

  it("replaces the open Chat and clears its roster highlight when Automations opens", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    const workspace = workspaceTrigger(view);

    expect(view.container.querySelector(".chat-pane")).toBeTruthy();
    expect(rosterRow(view, "Scout").classList.contains("is-active")).toBe(true);

    await openAutomations(view);
    await waitFor(() =>
      expect(element(view, ".automations-page").textContent).toContain("Weekly report"),
    );

    expect(view.container.querySelector(".chat-pane")).toBeNull();
    expect(view.container.querySelector(".select-chat")).toBeNull();
    expect(workspace.classList.contains("is-active")).toBe(true);
    expect(workspace.getAttribute("aria-current")).toBe("page");
    expect(rosterRow(view, "Scout").classList.contains("is-active")).toBe(false);

    flush(() => fireEvent.click(element(view, ".automations-page__back")));
    await waitFor(() => expect(view.container.querySelector(".automations-page")).toBeNull());
    expect(view.container.querySelector(".chat-pane")).toBeTruthy();
    expect(workspace.classList.contains("is-active")).toBe(false);
    expect(rosterRow(view, "Scout").classList.contains("is-active")).toBe(true);
  });
});

describe("Quiet Runs in Chat state", () => {
  useView();

  it("keeps quiet Run events out of Chat state and unread marks", async () => {
    const view = await openChat();
    const quiet = {
      chat: "h1",
      run: "quiet1",
      bot: "b1",
      command: "c1",
      message: "m1",
      quiet: true,
    };
    const unchanged = () => {
      expect(view.container.querySelector(".chat__state--working")).toBeNull();
      expect(view.container.querySelector(".chat__state--failed")).toBeNull();
      expect(view.container.querySelector(".bav--unread")).toBeNull();
      expect(view.container.querySelector(".roster__state")).toBeNull();
    };

    record("neha.run.queued", quiet);
    await drain();
    unchanged();
    record("neha.run.started", quiet);
    await drain();
    unchanged();
    record("neha.run.finished", { run: "quiet1", status: "succeeded", quiet: true });
    await drain();
    unchanged();
  });

  it("reads the real RunView quiet field without following the Run", async () => {
    space.activeRuns.h1 = "quiet-view";
    space.statuses.h1 = "idle";
    space.runs["quiet-view"] = { status: "running", quiet: true };
    const view = await openChat();
    await drain();

    expect(space.runShows).toContain("quiet-view");
    expect(view.container.querySelector(".chat__state--working")).toBeNull();
    expect(view.container.querySelector(".roster__state")).toBeNull();
    expect(view.container.querySelector(".bav--unread")).toBeNull();
  });

  it("still shows an Approval requested by a quiet Watcher check", async () => {
    const view = await openChat();
    record("neha.run.queued", {
      chat: "h1",
      run: "quiet-approval",
      bot: "b1",
      command: "c1",
      message: "m1",
      quiet: true,
    });
    record("neha.approval.requested", {
      approval: "a1",
      run: "quiet-approval",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
      computer: "p1",
      acting: "u1",
      index: 0,
      call: "c1",
    });

    await waitFor(() => expect(element(view, ".approval").textContent).toContain("printf hi"));
    expect(view.container.querySelector(".chat__state--working")).toBeNull();
  });
});
