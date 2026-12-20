// Automations in the Bot overview and settings: readable schedules, direct
// controls, recent Firings, and the live record updates that keep it current.

import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Chat } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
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

function row(view: View, work = "sw1"): HTMLElement {
  return element(view, `[data-standing-work="${work}"]`);
}

function action(view: View, text: string, work = "sw1"): HTMLButtonElement {
  const found = Array.from(row(view, work).querySelectorAll<HTMLButtonElement>("button")).find(
    (button) => button.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} action for ${work}`);
  return found;
}

// The pause switch on one Automation row of the Bot overview or the top-level
// Automations page.
function pauseSwitch(view: View, work = "sw1"): HTMLInputElement {
  const found = row(view, work).querySelector<HTMLInputElement>("input[role='switch']");
  if (!found) throw new Error(`no pause switch for ${work}`);
  return found;
}

function automationSwitch(page: HTMLElement): HTMLInputElement {
  const found = page.querySelector<HTMLInputElement>(".automations-page__row input[role='switch']");
  if (!found) throw new Error("no pause switch in Automations");
  return found;
}

function requiredMenuTrigger(view: View, work = "sw1"): HTMLButtonElement {
  const trigger = row(view, work).querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) throw new Error(`no actions menu for ${work}`);
  return trigger;
}

function menuAction(view: View, text: string, work = "sw1"): HTMLButtonElement {
  const trigger = row(view, work).querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) throw new Error(`no actions menu for ${work}`);
  if (trigger.getAttribute("aria-expanded") !== "true") {
    fireEvent.click(trigger);
    flush();
  }
  const found = Array.from(
    document.querySelectorAll<HTMLButtonElement>(".action-menu [role='menuitem']"),
  ).find((known) => known.textContent?.trim() === text);
  if (!found) throw new Error(`no ${text} menu action for ${work}`);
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

describe("Standing work", () => {
  useView();

  it("previews only the active Bot's schedules without reading every run history", async () => {
    desktop();
    space.chats = [space.chat, space.otherChat];
    space.standingWork = [
      standingWorkOf({ name: "Morning digest" }),
      standingWorkOf({
        work: "sw2",
        bot: space.otherBot.id,
        conversation: space.otherChat.id,
        name: "Evening digest",
      }),
    ];
    const view = await openChat();
    // The overview is on demand: opening it starts the preview read.
    openComputerPanel(view);
    await waitFor(() => expect(element(view, ".computer").textContent).toContain("Morning digest"));
    expect(element(view, ".computer").textContent).not.toContain("Evening digest");
    expect(space.asked).not.toContain("standing_work_history");
    record("neha.standing_work.fired", {
      work: "sw1",
      scheduled_at: "2026-01-09T09:00:00.000Z",
      outcome: { kind: "started", run: "preview-run" },
    });
    record("neha.run.finished", { run: "preview-run", status: "succeeded" });
    await drain();
    expect(space.asked).not.toContain("standing_work_history");
    flush(() => fireEvent.click(rosterRow(view, space.otherBot.name)));
    await waitFor(() => expect(element(view, ".computer").textContent).toContain("Evening digest"));
    expect(element(view, ".computer").textContent).not.toContain("Morning digest");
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
      expect(view.container.querySelector(".computer__schedule-empty")).toBeTruthy(),
    );
    expect(view.container.querySelector('[data-standing-work="sw1"]')).toBeNull();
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

  it("shows each schedule, state, creator, and Watcher semantics", async () => {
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
    await openStanding(view);

    expect(row(view).textContent).toContain("Every day at 09:00");
    expect(row(view).textContent).toContain("Active");
    expect(row(view, "sw2").textContent).toContain("Every Monday, Wednesday and Friday at 08:30");
    expect(row(view, "sw2").textContent).toContain("Paused");
    expect(row(view, "sw3").textContent).toContain("Once at");
    expect(row(view, "sw3").textContent).toContain("09:30");
    expect(row(view, "sw3").textContent).toContain("Completed");
    expect(row(view, "sw4").textContent).toContain("3 consecutive failures");
    expect(row(view, "sw5").textContent).toContain("Every 15 minutes, watching git status --short");
    expect(row(view, "sw5").textContent).toContain("Created by Grace");
    expect(row(view, "sw5").textContent).toContain(
      "Run now checks the command once. Work starts only if its output or exit code changes.",
    );

    flush(() => setLocale("zh-CN"));
    expect(row(view).textContent).toContain("每天 09:00");
    expect(row(view, "sw2").textContent).toContain("已暂停");
  });

  it("sends Pause, Resume, Run now, History, and confirmed Delete commands", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    await openStanding(view);

    flush(() => fireEvent.click(pauseSwitch(view)));
    await waitFor(() => expect(row(view).textContent).toContain("Paused"));
    expect(space.standingUpdates).toEqual([{ work: "sw1", paused: true }]);
    await waitFor(() => expect(pauseSwitch(view).disabled).toBe(false));

    flush(() => fireEvent.click(pauseSwitch(view)));
    await waitFor(() => expect(row(view).textContent).toContain("Active"));
    expect(space.standingUpdates[1]).toEqual({ work: "sw1", paused: false });
    await waitFor(() => expect(action(view, "Run now").disabled).toBe(false));

    flush(() => fireEvent.click(action(view, "Run now")));
    await waitFor(() => expect(space.standingRuns).toEqual(["sw1"]));
    await waitFor(() => expect(action(view, "Run now").disabled).toBe(false));

    expect(space.standingHistoryReads).toContainEqual({ work: "sw1", limit: 20 });
    flush(() => fireEvent.click(menuAction(view, "History")));
    await waitFor(() => expect(element(view, "[data-standing-history='sw1']")).toBeTruthy());

    flush(() => fireEvent.click(menuAction(view, "Delete")));
    expect(space.standingRemoves).toEqual([]);
    expect(row(view).textContent).toContain("Delete Weekly report? This cannot be undone.");
    flush(() => fireEvent.click(action(view, "Confirm delete")));
    await waitFor(() => expect(space.standingRemoves).toEqual(["sw1"]));
    await waitFor(() =>
      expect(view.container.querySelector("[data-standing-work='sw1']")).toBeNull(),
    );
  });

  it("keeps another Bot's rows, error, and busy state when a held delete fails", async () => {
    space.chats = [space.chat, space.otherChat];
    space.standingWork = [
      standingWorkOf(),
      standingWorkOf({ work: "sw2", bot: "b2", conversation: "h2", name: "Quill's report" }),
    ];
    const view = await openChat();
    await openStanding(view);
    const releaseDelete = space.holdCommand("standing_work_remove");
    const releasePause = space.holdCommand("standing_work_update");
    try {
      flush(() => fireEvent.click(menuAction(view, "Delete")));
      flush(() => fireEvent.click(action(view, "Confirm delete")));
      await waitFor(() =>
        expect(view.container.querySelector("[data-standing-work='sw1']")).toBeNull(),
      );

      // The User moves to another Bot's tab before the first write answers.
      flush(() => fireEvent.click(rosterRow(view, "Quill")));
      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
      await openStanding(view);
      expect(row(view, "sw2").textContent).toContain("Quill's report");
      flush(() => fireEvent.click(pauseSwitch(view, "sw2")));
      await waitFor(() => expect(row(view, "sw2").textContent).toContain("Paused"));

      space.refuse.standing_work_remove = new ProtocolError("internal", "delete failed");
      releaseDelete();
      await drain();
      expect(view.container.querySelector("[data-standing-work='sw1']")).toBeNull();
      expect(row(view, "sw2").textContent).toContain("Quill's report");
      expect(row(view, "sw2").textContent).toContain("Paused");
      expect(pauseSwitch(view, "sw2").disabled).toBe(true);
      expect(element(view, ".standing-work").querySelector(".banner--error")).toBeNull();

      releasePause();
      await waitFor(() => expect(space.standingUpdates).toEqual([{ work: "sw2", paused: true }]));
      await waitFor(() => expect(pauseSwitch(view, "sw2").disabled).toBe(false));
      expect(row(view, "sw2").textContent).toContain("Paused");
    } finally {
      releaseDelete();
      releasePause();
      delete space.refuse.standing_work_remove;
    }
  });

  it("replaces only the updated row when another row changed during the write", async () => {
    space.standingWork = [standingWorkOf(), standingWorkOf({ work: "sw2", name: "Other work" })];
    const view = await openChat();
    await openStanding(view);
    const release = space.holdCommand("standing_work_update");
    try {
      flush(() => fireEvent.click(pauseSwitch(view)));
      await waitFor(() => expect(row(view).textContent).toContain("Paused"));

      space.standingWork = [
        standingWorkOf(),
        standingWorkOf({ work: "sw2", name: "Changed while saving" }),
      ];
      record("neha.standing_work.updated", { work: "sw2", name: "Changed while saving" });
      await waitFor(() => expect(row(view, "sw2").textContent).toContain("Changed while saving"));

      release();
      await waitFor(() => expect(space.standingUpdates).toEqual([{ work: "sw1", paused: true }]));
      expect(view.container.querySelectorAll("[data-standing-work]")).toHaveLength(2);
      expect(row(view, "sw2").textContent).toContain("Changed while saving");
    } finally {
      release();
    }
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
    space.standingWork = [standingWorkOf({ bot: "b4", conversation: "h4", creator: "u2" })];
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
    await openStanding(view);

    expect(menuAction(view, "History").disabled).toBe(false);
    expect(pauseSwitch(view).disabled).toBe(true);
    flush(() => fireEvent.click(menuAction(view, "History")));
    await waitFor(() => expect(element(view, "[data-standing-history='sw1']")).toBeTruthy());
    const history = element(view, "[data-standing-history='sw1']");
    expect(history.textContent).toContain("Started");
    expect(history.textContent).not.toContain("Run succeeded");
    expect(history.textContent).not.toContain("Run failed");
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
    space.standingWork = [standingWorkOf({ bot: "b4", conversation: "h4", creator: "u2" })];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Aria")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Aria"));
    await openStanding(view);

    const trigger = requiredMenuTrigger(view);
    flush(() => fireEvent.click(trigger));
    const history = menuAction(view, "History");
    await waitFor(() => expect(document.activeElement).toBe(history));
    flush(() => fireEvent.keyDown(history, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector(".action-menu")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("keeps a history read failure inside the history view", async () => {
    space.standingWork = [standingWorkOf()];
    space.refuse.standing_work_history = new ProtocolError("internal", "history failed");
    const view = await openChat();
    await openStanding(view);

    await waitFor(() => expect(row(view).textContent).toContain("Recent result unavailable"));
    expect(row(view).textContent).not.toContain("The Space cannot complete this request.");
    expect(element(view, ".standing-work").querySelector(".banner--error")).toBeNull();
    flush(() => fireEvent.click(menuAction(view, "History")));
    await waitFor(() =>
      expect(element(view, "[data-standing-history='sw1']").textContent).toContain(
        "The Space cannot complete this request.",
      ),
    );
  });

  it("renders all three outcomes, four skip reasons, and failed or cancelled runs", async () => {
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
    await openStanding(view);
    flush(() => fireEvent.click(menuAction(view, "History")));
    await waitFor(() => expect(element(view, "[data-standing-history='sw1']")).toBeTruthy());

    const history = element(view, "[data-standing-history='sw1']");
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
      ...history.querySelectorAll(".standing-work__firing .standing-work__outcome"),
    ];
    expect(outcomes.length).toBeGreaterThan(0);
    expect(outcomes.every((badge) => badge.classList.contains("badge"))).toBe(true);
  });

  it("hides the pause switch on a completed Automation and uses the shared status badge", async () => {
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
    await openStanding(view);
    expect(pauseSwitch(view).disabled).toBe(false);
    expect(row(view, "sw3").querySelector("input[role='switch']")).toBeNull();
    expect(row(view, "sw3").textContent).toContain("Completed");
    const status = row(view, "sw3").querySelector(".standing-work__status");
    expect(status?.classList.contains("badge")).toBe(true);
    expect(status?.textContent).toBe("Completed");
  });

  it("shows the shared loading state while a history read is pending", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    // The overview prefetches a row's history; hold that read too so the
    // row's own History action stays pending while the fold is open.
    const releasePrefetch = space.holdCommand("standing_work_history");
    const releaseHistory = space.holdCommand("standing_work_history");
    try {
      await openStanding(view);
      flush(() => fireEvent.click(menuAction(view, "History")));
      const history = element(view, "[data-standing-history='sw1']");
      await waitFor(() => expect(history.querySelector(".loading-state")).toBeTruthy());
      const loading = history.querySelector(".loading-state");
      expect(loading?.getAttribute("role")).toBe("status");
      expect(loading?.textContent).toContain("Loading history…");
    } finally {
      releasePrefetch();
      releaseHistory();
    }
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

  it("updates the row and next_due when a Standing Work event arrives", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    await openStanding(view);
    expect(row(view).textContent).toContain("Jan 9");

    space.standingWork = [
      standingWorkOf({ next_due: "2026-01-10T10:00:00.000Z", name: "Daily summary" }),
    ];
    record("neha.standing_work.updated", { work: "sw1", name: "Daily summary" });
    record("neha.standing_work.fired", {
      work: "sw1",
      scheduled_at: "2026-01-09T09:00:00.000Z",
      outcome: { kind: "started", run: "sr2" },
    });

    await waitFor(() => expect(row(view).textContent).toContain("Daily summary"));
    await waitFor(() => expect(row(view).textContent).toContain("Jan 10"));
  });

  it("accepts added events only for the Bot whose panel is open", async () => {
    space.standingWork = [];
    const view = await openChat();
    await openStanding(view);

    const mine = standingWorkOf({ work: "sw1", bot: "b1", name: "Scout's work" });
    space.standingWork = [mine];
    record("neha.standing_work.added", addedData(mine));
    await waitFor(() => expect(row(view, "sw1").textContent).toContain("Scout's work"));

    const other = standingWorkOf({ work: "sw2", bot: "b2", name: "Quill's work" });
    space.standingWork = [mine, other];
    record("neha.standing_work.added", addedData(other));
    await drain();

    expect(view.container.querySelectorAll("[data-standing-work]")).toHaveLength(1);
    expect(view.container.querySelector("[data-standing-work='sw2']")).toBeNull();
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
    await openStanding(view);
    flush(() => fireEvent.click(menuAction(view, "History")));
    await waitFor(() =>
      expect(element(view, "[data-standing-history='sw1']").textContent).toContain(
        "Run in progress",
      ),
    );

    space.standingHistory.sw1 = [
      standingFireOf({
        outcome: { kind: "started", run: "sr1" },
        run_status: "succeeded",
      }),
    ];
    record("neha.run.finished", { run: "sr1", status: "succeeded" });
    await waitFor(() =>
      expect(element(view, "[data-standing-history='sw1']").textContent).toContain("Run succeeded"),
    );
  });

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

  it("opens Edit in the Bot's Chat with a named draft and composer focus", async () => {
    space.standingWork = [standingWorkOf()];
    const view = await openChat();
    await openStanding(view);

    flush(() => fireEvent.click(menuAction(view, "Edit time")));
    await waitFor(() => expect(view.container.querySelector(".bot-panel")).toBeNull());
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe(
        "Edit schedule for Weekly report",
      ),
    );
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".composer__input")));

    await openStanding(view);
    flush(() => fireEvent.click(menuAction(view, "Edit prompt")));
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe(
        "Edit prompt for Weekly report",
      ),
    );
  });

  it("rolls a refused change back and explains who may change Standing Work", async () => {
    space.standingWork = [standingWorkOf()];
    space.refuse.standing_work_update = new ProtocolError(
      "forbidden",
      "only the creator or owner may change this Standing Work",
    );
    const view = await openChat();
    await openStanding(view);

    flush(() => fireEvent.click(pauseSwitch(view)));
    await waitFor(() =>
      expect(element(view, ".standing-work").textContent).toContain(
        "Only the creator or the Bot's owner can change this Automation.",
      ),
    );
    expect(row(view).textContent).toContain("Active");
    expect(pauseSwitch(view).checked).toBe(true);
    expect(pauseSwitch(view).disabled).toBe(false);
  });

  it("retries a refused Automations read with a read, not with a change", async () => {
    space.standingWork = [standingWorkOf()];
    space.refuse.standing_work_list = new Error("the Space failed");
    const view = await openChat();
    await chooseWorkspace(view, "Automations");
    const page = await waitFor(() => element<HTMLElement>(view, ".automations-page"));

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
    await chooseWorkspace(view, "Automations");
    const page = await waitFor(() => element<HTMLElement>(view, ".automations-page"));
    await waitFor(() => expect(page.textContent).toContain("Weekly report"));

    // A change the Space accepts re-reads the list, and this read is refused.
    space.refuse.standing_work_list = new Error("the Space failed");
    flush(() => fireEvent.click(automationSwitch(page)));
    await waitFor(() => expect(page.textContent).toContain("Could not read Automations."));

    // A change the Space refuses, while the read failure still stands. The two
    // refusals name different things, so neither may speak for the other.
    space.refuse.standing_work_update = new ProtocolError(
      "forbidden",
      "only the creator or owner may change this Standing Work",
    );
    flush(() => fireEvent.click(automationSwitch(page)));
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

    await chooseWorkspace(view, "Automations");
    await waitFor(() => expect(element(view, ".automations-page")).toBeTruthy());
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
