// The Bot overview and its separate settings surface.

import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { MemoryEntry, PlanEntry, Rule } from "@/shared/api";
import { api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { botUsageOf, space, usageOf } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  mobile,
  openBotPanel,
  openBotTab,
  openChat,
  panelText,
  record,
  renderApp,
  rosterRow,
  settingsSection,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = ReturnType<typeof renderApp>;

// A plan of `total` entries with the first `done` finished.
function plan(total: number, done: number): PlanEntry[] {
  return Array.from({ length: total }, (_, index) => ({
    title: `Line ${index + 1}`,
    state: index < done ? "done" : index === done ? "doing" : "pending",
  }));
}

// The Ask rule the Bot holds, which its Rules & memory tab lists.
function askRule(): Rule {
  return {
    rule: "rule1",
    bot: "b1",
    user: "u1",
    seq: "1",
    effect: "ask",
    tool: "shell",
    command_prefix: "git",
    path_prefix: null,
    screen: false,
  };
}

// A memory entry the Bot keeps, as memory_list names it.
function memoryOf(text: string): MemoryEntry {
  return {
    memory: "mem1",
    kind: "rule",
    scope: "owner",
    scope_id: null,
    author: "u1",
    author_bot: false,
    source: "m1",
    source_kind: "message",
    size: Array.from(text).length,
    readable: true,
    removable: true,
    text,
  };
}

function more(view: View) {
  flush(() => fireEvent.click(element(view, "button[data-bot-more], [data-bot-more] button")));
}

// The identity fields and the instructions live behind their own folds, so a
// test opens the fold the owner opens before reading or typing in it.
function identity(view: View) {
  const toggle = element(view, "[data-bot-identity-edit]");
  if (toggle.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(toggle));
}

function instructions(view: View) {
  const row = element(view, "[data-bot-instructions]");
  if (row.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(row));
}

function advanced(view: View) {
  const trigger = element(view, "[data-bot-advanced]");
  if (trigger.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(trigger));
}

// Scout stays an ordinary Bot whose access and tabs its owner edits; Quill
// holds the built-in Primary Bot seat.
function ordinaryBot(): void {
  space.extraBots = [space.otherBot];
  space.primaryBot = space.otherBot.id;
}

function usageGroups(view: View) {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>(".bot-usage__group")).map(
    (group) => ({
      title: group.querySelector(".bot-usage__name")?.textContent ?? "",
      values: Array.from(group.querySelectorAll(".usage-counts dd")).map(
        (value) => value.textContent ?? "",
      ),
    }),
  );
}

describe("the Bot details panel", () => {
  useView();

  it("opens an overview from the title, then settings only from the gear", async () => {
    const view = await openChat();
    // The Chat header's picture and name are one control into the same panel,
    // so the header offers one focus target and no disclosure glyph.
    const control = element(view, ".chat__name");
    expect(control.querySelector(".chat__avatar")).toBeTruthy();
    expect(control.querySelector(".chat__name-chev")).toBeNull();
    expect(element(view, ".chat__identity").querySelectorAll("button")).toHaveLength(1);
    const reads = space.asked.filter((name) => name === "bot_show").length;
    flush(() => fireEvent.click(control));
    await waitFor(() => expect(element(view, ".computer__settings")).toBeTruthy());
    expect(view.container.querySelector(".bot-panel")).toBeNull();
    expect(space.asked.filter((name) => name === "bot_show")).toHaveLength(reads);
    await openBotPanel(view);
    // The panel takes the keyboard when it opens.
    expect(document.activeElement).toBe(element(view, ".bot-panel"));

    // Back restores the gear; closing the overview returns to the Chat title.
    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".bot-panel")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".computer__settings")));
    flush(() => fireEvent.click(element(view, ".computer__close")));
    expect(document.activeElement).toBe(element(view, ".chat__name"));
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    await drain();
  });

  it("shows the panel while it reads the Bot", async () => {
    const view = await openChat();
    space.holdBotShow();
    try {
      flush(() => fireEvent.click(element(view, ".chat__name")));
      await waitFor(() => expect(element(view, ".computer__settings")).toBeTruthy());
      flush(() => fireEvent.click(element(view, ".computer__settings")));
      await waitFor(() =>
        expect(element(view, ".bot-panel .bot-panel__loading").textContent).toBe(
          "Loading the Bot…",
        ),
      );
      // The surface is there to leave, even before its rows are: Back
      // returns to the Chat, and no empty main area stands in for it.
      expect(element(view, ".bot-panel .page__back")).toBeTruthy();
      expect(view.baseElement.querySelector("[data-bot-home]")).toBeNull();
    } finally {
      space.releaseBotShow();
    }
    await waitFor(() =>
      expect(element(view, ".bot-settings__name-text").textContent).toBe("Scout"),
    );
    identity(view);
    expect(element<HTMLInputElement>(view, '[name="bot_name"]').value).toBe("Scout");
  });

  it("keeps the Bot's picture inside the same control as the name", async () => {
    const view = await openChat();
    const picture = element(view, ".chat__avatar");
    // The picture is part of the one identity button, so pressing it opens the
    // same panel the name does.
    expect(picture.closest("button")).toBe(element(view, ".chat__name"));
    flush(() => fireEvent.click(picture));
    await waitFor(() => expect(element(view, ".computer__bot-name").textContent).toBe("Scout"));
    await drain();
  });

  it("keeps low-frequency tools folded while automations and usage stay visible", async () => {
    ordinaryBot();
    const view = await openChat();
    await openBotPanel(view);
    expect(element(view, "[data-bot-advanced]").getAttribute("aria-expanded")).toBe("false");
    expect(element(view, '[data-bot-tab="memory"]')).toBeTruthy();
    expect(element(view, "[data-bot-share]").getAttribute("aria-label")).toContain("Share");
    expect(view.queryByText("Usage & runs")).toBeTruthy();
    expect(element(view, '[data-bot-tab="automations"]')).toBeTruthy();
    expect(view.container.querySelector(".bot-usage")).toBeNull();
    await openBotTab(view, "activity");
    expect(element(view, ".bot-usage")).toBeTruthy();
    expect(view.getByRole("heading", { level: 1, name: /Scout.*Activity/ })).toBeTruthy();
    await openBotTab(view, "info");
    expect(element(view, "[data-bot-home]")).toBeTruthy();
    expect(view.getByRole("heading", { level: 1, name: "Bot settings" })).toBeTruthy();
    expect(view.container.querySelector(".bot-usage")).toBeNull();
  });

  it("keeps the draft visible if leaving settings would lose a refused write", async () => {
    const view = await openChat();
    await openBotPanel(view);
    const release = space.holdCommand("bot_update");
    identity(view);
    instructions(view);
    const field = element<HTMLTextAreaElement>(view, '[name="bot_instructions"]');
    try {
      flush(() => fireEvent.input(field, { target: { value: "Ask before sharing the report." } }));
      flush(() => fireEvent.blur(field));
      await waitFor(() =>
        expect(element<HTMLInputElement>(view, '[name="bot_name"]').disabled).toBe(true),
      );
      flush(() => fireEvent.click(element(view, ".bot-panel .page__back")));
      space.refuse.bot_update = new Error("denied");
    } finally {
      release();
    }
    await waitFor(() => expect(element(view, "[data-bot-instructions-error]")).toBeTruthy());
    expect(field.isConnected).toBe(true);
    expect(field.value).toBe("Ask before sharing the report.");
  });

  it("keeps both fields locked until the entire save finishes, including the roster refresh", async () => {
    const view = await openChat();
    await openBotPanel(view);
    const release = space.holdCommand("bot_list");
    identity(view);
    instructions(view);
    const field = element<HTMLTextAreaElement>(view, '[name="bot_instructions"]');
    const name = element<HTMLInputElement>(view, '[name="bot_name"]');
    try {
      flush(() => fireEvent.input(field, { target: { value: "Use the approved draft." } }));
      flush(() => fireEvent.blur(field));
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      await drain();
      expect(name.disabled).toBe(true);
      expect(field.disabled).toBe(true);
    } finally {
      release();
    }
    await waitFor(() => expect(field.disabled).toBe(false));
    expect(name.disabled).toBe(false);
    expect(element(view, "[data-bot-instructions-saved]").textContent).toBe("Saved");
  });

  it("says what the Bot is doing, and how far its plan has come", async () => {
    const view = await openChat();
    record("neha.run.started", {
      chat: "h1",
      run: "r1",
      bot: "b1",
      command: "c1",
      message: "m1",
    });
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan(5, 2) });
    await waitFor(() => expect(element(view, ".roster__state").textContent).toContain("Working"));
    await openBotPanel(view);

    await openBotTab(view, "activity");
    await waitFor(() => expect(panelText(view, "Current work")).toContain("Working"));
    expect(panelText(view, "Current work")).toContain("2 of 5 done");
    expect(panelText(view, "Current work")).toContain("Workstation");
    const planRow = view.getByRole("button", { name: /Plan.*2 of 5 done/ });
    expect(planRow.getAttribute("aria-expanded")).toBe("false");
    expect(view.queryByText("Line 3")).toBeNull();
    flush(() => fireEvent.click(planRow));
    expect(planRow.getAttribute("aria-expanded")).toBe("true");
    expect(view.getByText("Line 3")).toBeTruthy();
    expect(view.getByText("In progress")).toBeTruthy();
    expect(view.getAllByText("Done")).toHaveLength(2);

    // A failed Run says why it failed.
    record("neha.run.finished", { chat: "h1", run: "r1", status: "failed", error: "it broke" });
    await drain();
    record("neha.run.started", {
      chat: "h1",
      run: "r2",
      bot: "b1",
      command: "c2",
      message: "m2",
    });
    record("neha.run.finished", { chat: "h1", run: "r2", status: "failed", error: "it broke" });
    await drain();
  });

  it("shows all retained, seven-day, and thirty-day Usage with its coverage", async () => {
    space.bot.usage = botUsageOf({
      total: usageOf({ uncached_input: 12_345, cache_read: 2_000, output: 400 }),
      last_7_days: usageOf(),
      last_30_days: usageOf({ cache_write: 300_000, reasoning: 1 }),
      since: new Date(2026, 0, 1, 9, 30).toISOString(),
    });
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "activity");
    const usageSection = view.getByRole("region", { name: "Usage" });
    expect(usageSection.textContent).toContain("Usage");
    expect(usageSection.textContent).toContain("Tokens");
    expect(usageSection.textContent).toContain("Since Jan 1, 2026");
    expect(usageSection.textContent).not.toContain("09:30");
    expect(usageSection.querySelector("time")?.getAttribute("aria-label")).toBe(
      "Coverage since Jan 1, 2026, 09:30",
    );
    expect(usageGroups(view)).toEqual([
      { title: "All retained Runs", values: [] },
      { title: "Last 7 days", values: [] },
      { title: "Last 30 days", values: [] },
    ]);
    const summaryOf = (name: string) => {
      const summary = view.getByText(name).closest("summary");
      if (!summary) throw new Error(`no ${name} summary`);
      return summary;
    };
    expect(summaryOf("All retained Runs").getAttribute("aria-label")).toBe(
      "All retained Runs · 14,745 tokens",
    );
    expect(summaryOf("Last 7 days").getAttribute("aria-label")).toBe("Last 7 days · 0 tokens");
    expect(summaryOf("Last 30 days").getAttribute("aria-label")).toBe(
      "Last 30 days · 300,000 tokens",
    );

    flush(() => fireEvent.click(summaryOf("All retained Runs")));
    expect(usageSection.textContent).toContain("Since Jan 1, 2026, 09:30");
    expect(usageGroups(view)[0]?.values).toEqual(["12.3K", "2K", "0", "400", "0"]);
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "All retained Runs · Show exact counts" })),
    );
    expect(usageGroups(view)[0]?.values).toEqual(["12,345", "2,000", "0", "400", "0"]);
    expect(usageSection.textContent).toContain("Total 14,745");
    expect(
      view.getByRole("button", {
        name: "All retained Runs · Hide exact counts · 14,745 tokens",
      }),
    ).toBeTruthy();

    flush(() => setLocale("zh-CN"));
    expect(view.getByRole("region", { name: "用量" })).toBeTruthy();
    expect(element(view, ".bot-usage h2").textContent).toContain("用量");
    expect(element(view, ".bot-usage").textContent).toContain("自 2026-01-01 09:30");
    expect(usageGroups(view).map((group) => group.title)).toEqual([
      "所有保留的运行",
      "近 7 天",
      "近 30 天",
    ]);
    expect(summaryOf("近 7 天").getAttribute("aria-label")).toBe("近 7 天 · 0 个 Token");
  });

  it("shows an empty Usage state when the Bot has no retained Run", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "activity");
    expect(panelText(view, "Usage")).toContain("No usage has been recorded yet.");
    expect(view.baseElement.querySelector(".bot-usage__groups")).toBeNull();
    expect(view.baseElement.querySelector(".bot-usage .usage-counts")).toBeNull();
  });

  it("expands zero Usage groups to their five counters on press", async () => {
    space.bot.usage = botUsageOf({ since: new Date(2026, 0, 1, 9, 30).toISOString() });
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "activity");
    expect(view.getByRole("region", { name: "Usage" }).textContent).toContain("Since Jan 1, 2026");
    const summaries = [
      view.getByText("All retained Runs").closest("summary"),
      view.getByText("Last 7 days").closest("summary"),
      view.getByText("Last 30 days").closest("summary"),
    ];
    for (const summary of summaries) {
      expect(summary?.getAttribute("aria-label")).toMatch(/· 0 tokens$/);
      expect(summary?.getAttribute("aria-expanded")).toBe("false");
    }
    expect(view.queryByText("Uncached input")).toBeNull();
    flush(() => fireEvent.click(summaries[0]!));
    expect(summaries[0]?.getAttribute("aria-expanded")).toBe("true");
    const counts = view.getByText("Uncached input").closest("dl");
    if (!counts) throw new Error("no zero Usage counts");
    expect(within(counts).getAllByText("0")).toHaveLength(5);
    expect(view.getByText("Incl. reasoning")).toBeTruthy();
    expect(view.queryByRole("button", { name: /exact counts/ })).toBeNull();

    flush(() => fireEvent.click(summaries[0]!));
    expect(summaries[0]?.getAttribute("aria-expanded")).toBe("false");
    expect(view.queryByText("Uncached input")).toBeNull();
  });

  it("names the Bot and puts the enabled tools on their own page", async () => {
    const view = await openChat();
    await openBotPanel(view);
    expect(element(view, ".bot-settings__name-text").textContent).toBe("Scout");
    identity(view);
    expect(element<HTMLInputElement>(view, '[name="bot_name"]').value).toBe("Scout");
    expect(element(view, "[data-bot-home]").textContent).toContain("Space default");
    await openBotTab(view, "tools");
    // The skills and MCP servers the Bot has enabled are named by the Space's
    // own lists, not by their identifiers.
    expect(element(view, "[data-bot-page]").textContent).toContain("Weekly report");
    expect(element(view, "[data-bot-page]").textContent).toContain("Search");
  });

  it("links to Channels only while the Bot is the WeChat target", async () => {
    ordinaryBot();
    const view = await openChat();
    const read = vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [
        {
          kind: "weixin",
          connected: true,
          status: "active",
          sync_mode: "smart",
          target_bot_id: space.bot.id,
          target_bot_name: space.bot.name,
          target_follows_primary: true,
          proactive_window_active: true,
          last_inbound_at: null,
          last_error: null,
        },
      ],
    });
    await openBotPanel(view);
    more(view);
    const channel = await waitFor(() => button(view, "Channel settings · Connected to WeChat"));
    flush(() => fireEvent.click(channel));
    await waitFor(() => expect(panelText(view, "Channels")).toBeTruthy());
    const section = settingsSection(view, "Channels", "channels");
    expect(section.getAttribute("aria-current")).toBe("page");

    const disconnect = vi.spyOn(api, "disconnectChannel").mockResolvedValue(undefined);
    const trigger = await waitFor(() => button(view, "Disconnect"));
    fireEvent.click(trigger);
    const confirm = await waitFor(() => {
      const candidate = view.baseElement.querySelector<HTMLButtonElement>(
        ".inline-confirm .btn--danger",
      );
      if (!candidate) throw new Error("no disconnect confirmation");
      return candidate;
    });
    fireEvent.click(confirm);
    await waitFor(() => expect(disconnect).toHaveBeenCalledWith("weixin"));

    // Closing Settings re-reads the channel, so the Info row cannot keep
    // claiming a connection the User just removed.
    read.mockResolvedValue({ enabled: true, channels: [] });
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await drain();
    more(view);
    expect(element(view, '[role="menu"]').textContent).not.toContain("Channel settings");
  });

  it("keeps the Primary Bot's channel row before a connection and opens Channels", async () => {
    space.primaryBot = space.bot.id;
    const view = await openChat();
    await openBotPanel(view);

    const row = element<HTMLButtonElement>(view, '[data-bot-row="channels"]');
    expect(row.textContent).toContain("Connect WeChat or Telegram");
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(panelText(view, "Channels")).toBeTruthy());
    expect(settingsSection(view, "Channels", "channels").getAttribute("aria-current")).toBe("page");
  });

  it("opens Channels from the Primary Bot's empty Chat", async () => {
    space.primaryBot = space.bot.id;
    const view = await openChat();

    flush(() => fireEvent.click(button(view, "Chat on WeChat or Telegram")));
    await waitFor(() => expect(panelText(view, "Channels")).toBeTruthy());
    expect(settingsSection(view, "Channels", "channels").getAttribute("aria-current")).toBe("page");
  });

  it("hides both Primary Bot channel entries when the channel flags are off", async () => {
    space.primaryBot = space.bot.id;
    space.featureFlags.flags.channel_weixin = false;
    space.featureFlags.flags.channel_telegram = false;
    const view = await openChat();

    expect(view.baseElement.querySelector(".chat__channels-link")).toBeNull();
    await openBotPanel(view);
    expect(view.baseElement.querySelector('[data-bot-row="channels"]')).toBeNull();
  });

  it("opens Added from the owner's quiet Manage plugins link", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "tools");

    flush(() => fireEvent.click(button(view, "Manage plugins")));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    expect(element(view, ".settings__heading").textContent).toBe("Plugins");
    expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe("Plugins");
  });

  it("shares no Manage plugins link with a Bot reader who is not its owner", async () => {
    space.bot.owner = "u2";
    space.bot.access = { kind: "named", users: ["u1"] };
    try {
      const view = await openChat();
      await openBotPanel(view);
      await openBotTab(view, "tools");
      expect(view.baseElement.textContent).not.toContain("Manage plugins");
    } finally {
      space.bot.owner = "u1";
      space.bot.access = { kind: "owner_only" };
    }
  });

  it("refreshes tools after Skill, MCP, and Bot binding events", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "tools");

    space.skills = space.skills.map((skill) =>
      skill.id === "k1" ? { ...skill, name: "Renamed report" } : skill,
    );
    record("neha.skill.updated", { skill: "k1" });
    await waitFor(() =>
      expect(element(view, "[data-bot-page]").textContent).toContain("Renamed report"),
    );

    space.servers = space.servers.map((server) =>
      server.server === "s1" ? { ...server, name: "Renamed search" } : server,
    );
    record("neha.mcp.server.updated", { server: "s1" });
    await waitFor(() =>
      expect(element(view, "[data-bot-page]").textContent).toContain("Renamed search"),
    );

    space.bot.skills = [];
    record("neha.bot.skill.disabled", { bot: "b1", skill: "k1" });
    await waitFor(() =>
      expect(
        element<HTMLInputElement>(view, '[data-bot-tool-package="g1"] input[type="checkbox"]')
          .checked,
      ).toBe(false),
    );
  });

  it("drops a delayed page read that predates a Primary Bot deletion", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    const reads = space.asked.filter((name) => name === "bot_show").length;
    space.holdBotShow(true);
    try {
      flush(() => fireEvent.click(element(view, ".chat__name")));
      await waitFor(() => expect(element(view, ".computer__settings")).toBeTruthy());
      flush(() => fireEvent.click(element(view, ".computer__settings")));
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "bot_show")).toHaveLength(reads + 1),
      );
      expect(element(view, ".bot-panel .bot-panel__loading").textContent).toBe("Loading the Bot…");

      // The held answer names Quill non-Primary. Deleting Scout starts a newer
      // guarded read, which must win when both answers arrive together.
      space.chats = space.chats.filter((chat) => chat.bot !== space.bot.id);
      space.primaryBot = null;
      record("neha.bot.deleted", { bot: space.bot.id, deleted_by: "u2" });
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "bot_show")).toHaveLength(reads + 2),
      );
    } finally {
      space.releaseBotShow();
    }

    await waitFor(() =>
      expect(element(view, ".bot-settings__name-text").textContent).toBe("Quill"),
    );
    identity(view);
    expect(element<HTMLInputElement>(view, '[name="bot_name"]').value).toBe("Quill");
    // The newer read named Quill the Primary Bot; the held older answer did
    // not, so its safe replacement must not erase the Primary note.
    expect(view.container.querySelector("[data-bot-primary-note]")).toBeTruthy();
    await drain();
  });

  it("offers no management switch and no Primary change or Delete for the Primary Bot", async () => {
    space.primaryBot = space.bot.id;
    const view = await openChat();
    await openBotPanel(view);
    advanced(view);
    expect(view.container.querySelector('input[name="bot_manage_bots"]')).toBeNull();
    expect(rosterRow(view, "Scout").querySelector("[data-primary-bot]")).toBeTruthy();
    more(view);
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    const labels = [...view.baseElement.querySelectorAll('[role="menuitem"]')].map((item) =>
      item.textContent?.trim(),
    );
    expect(labels).toContain("Manage plugins");
    expect(labels).not.toContain("Primary Bot");
    expect(labels).not.toContain("Set as Primary Bot");
    expect(labels).not.toContain("Delete Bot");
    expect(space.frames.some((frame) => frame.name === "user_primary_bot_set")).toBe(false);
  });

  it("keeps approval rules separate from the Bot's memory", async () => {
    space.rules = [askRule()];
    const memory = memoryOf("Remember the release train.");
    space.memories = { b1: [memory] };
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "rules");

    expect(panelText(view, "Approval rules")).toContain("Ask");
    expect(panelText(view, "Approval rules")).toContain("git");
    expect(view.container.querySelector(".memory__scope")).toBeNull();
    await openBotTab(view, "memory");
    await waitFor(() => expect(panelText(view, "Memory")).toContain("Remember the release train."));
    expect(panelText(view, "Memory")).toContain("Guidelines");
    expect(panelText(view, "Memory")).toContain("Owner");
    expect(panelText(view, "Memory")).not.toContain(" / 4000");
  });
});

describe("the Bot details panel on a phone", () => {
  useView();

  it("fills the screen as the one surface with Back", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__row")));
    await waitFor(() => expect(element(view, ".chat__name")).toBeTruthy());
    await openBotPanel(view);
    expect(element(view, ".app").className).toContain("app--detail");
    // Back restores the actual control which opened settings.
    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".bot-panel")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".computer__settings")));
  });
});

describe("the profile's editing entries reach the settings home", () => {
  // Every test in this file starts from the same browser, so the suite's own
  // viewport, Space, storage, and address-bar hooks apply here too. Without
  // them a previous test's open overview and remembered column choice would
  // make the next press act on the surface the reader already had.
  useView();

  // The sidebar owns no settings read: its pencil and picture send a one-time
  // request through the Chat page, the app navigation, and the shell, and the
  // settings home applies it once its own read of that Bot is ready.
  it("opens the identity editor and focuses the name from the sidebar's pencil", async () => {
    const view = await openChat();
    const reads = space.asked.filter((name) => name === "bot_show").length;
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, "[data-bot-profile-edit]")).toBeTruthy());
    // Opening the overview alone never reads a settings snapshot.
    expect(space.asked.filter((name) => name === "bot_show")).toHaveLength(reads);

    flush(() => fireEvent.click(element(view, "[data-bot-profile-edit]")));
    await waitFor(() => expect(element(view, "[data-bot-home]")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view, '.bot-panel [name="bot_name"]')),
    );
    expect(element(view, '[name="bot_name"]').closest("[data-bot-identity-fields]")).toBeTruthy();
    expect(element(view, "[data-bot-identity-edit]").getAttribute("aria-expanded")).toBe("true");
    // The pencil is one request: coming back to the home later reads as words.
    flush(() => fireEvent.click(element(view, ".bot-panel .page__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".bot-panel")).toBeNull());
    await openBotPanel(view);
    expect(view.baseElement.querySelector("[data-bot-identity-fields]")).toBeNull();
    expect(view.baseElement.querySelector(".bot-settings__name-text")?.textContent).toBe("Scout");
    await drain();
  });

  it("opens the picture chooser from the sidebar's picture and cancels with zero writes", async () => {
    const view = await openChat();
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, "[data-bot-profile-picture]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-bot-profile-picture]")));
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
    const updatesBefore = space.asked.filter((name) => name === "bot_update").length;
    flush(() => fireEvent.click(within(document.body).getByRole("button", { name: "Cancel" })));
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeNull());
    // Closing the chooser stays on Bot settings and sends no bot_update.
    expect(element(view, "[data-bot-home]")).toBeTruthy();
    expect(space.asked.filter((name) => name === "bot_update")).toHaveLength(updatesBefore);
    await drain();
  });

  it("returns to the Library tab after renaming via the sidebar's pencil", async () => {
    const view = await openChat();
    flush(() => fireEvent.click(element(view, ".chat__name")));
    const libraryTab = await waitFor(() =>
      within(view.container).getByRole("tab", { name: "Library" }),
    );
    flush(() => fireEvent.click(libraryTab));
    await waitFor(() => expect(libraryTab.getAttribute("aria-selected")).toBe("true"));

    flush(() => fireEvent.click(element(view, "[data-bot-profile-edit]")));
    const nameInput = await waitFor(() =>
      element<HTMLInputElement>(view, '.bot-panel [name="bot_name"]'),
    );
    flush(() => fireEvent.input(nameInput, { target: { value: "Scout Renamed" } }));
    flush(() => fireEvent.blur(nameInput));
    await waitFor(() => expect(space.bot.name).toBe("Scout Renamed"));

    flush(() => fireEvent.click(element(view, ".bot-panel .page__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".bot-panel")).toBeNull());
    const restoredTab = await waitFor(() =>
      within(view.container).getByRole("tab", { name: "Library" }),
    );
    expect(restoredTab.getAttribute("aria-selected")).toBe("true");
    await drain();
  });

  it("drops the request when another surface leaves the Bot's settings", async () => {
    const view = await openChat();
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, "[data-bot-profile-edit]")).toBeTruthy());

    // The request is issued and the panel read is held, so the surface is left
    // before its Bot arrives.
    space.holdBotShow();
    try {
      flush(() => fireEvent.click(element(view, "[data-bot-profile-edit]")));
      await waitFor(() => expect(element(view, ".bot-panel .bot-panel__loading")).toBeTruthy());
      flush(() => fireEvent.click(element(view, ".bot-panel .page__back")));
      await waitFor(() => expect(view.baseElement.querySelector(".bot-panel")).toBeNull());
    } finally {
      space.releaseBotShow();
    }
    await drain();

    // Reopening the same Bot's settings reads as words: the request is gone.
    await openBotPanel(view);
    expect(view.baseElement.querySelector("[data-bot-identity-fields]")).toBeNull();
    expect(view.baseElement.querySelector(".bot-settings__name-text")?.textContent).toBe("Scout");
    await drain();
  });
});
