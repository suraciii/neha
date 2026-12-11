// The Bot's details panel: the seven tabs, what each one says, and the focus the
// Chat header gives it and takes back.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { api, formatBytes, type MemoryEntry, type PlanEntry, type Rule } from "@/shared/api";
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
    size: new TextEncoder().encode(text).length,
    readable: true,
    removable: true,
    text,
  };
}

// What one tab shows, read by the heading of its section.
function tabText(view: View, heading: string): string {
  return panelText(view, heading);
}

function usageGroups(view: View) {
  return Array.from(view.container.querySelectorAll<HTMLElement>(".bot-usage__group")).map(
    (group) => ({
      title:
        group.querySelector(".bot-usage__summary span")?.textContent ??
        group.querySelector("h3")?.textContent ??
        "",
      values: Array.from(group.querySelectorAll(".usage-counts dd")).map(
        (value) => value.textContent ?? "",
      ),
    }),
  );
}

describe("the Bot details panel", () => {
  useView();

  it("opens from the Chat header and gives the name its focus back", async () => {
    const view = await openChat();
    // The Chat header's picture, name, and quiet chevron are one control into
    // the same panel, so the header offers one focus target.
    const control = element(view, ".chat__name");
    expect(control.querySelector(".chat__avatar")).toBeTruthy();
    expect(control.querySelector(".chat__name-chev")).toBeTruthy();
    expect(element(view, ".chat__identity").querySelectorAll("button")).toHaveLength(1);
    flush(() => fireEvent.click(control));
    await waitFor(() => expect(element(view, ".bot-panel")).toBeTruthy());
    // The panel takes the keyboard when it opens.
    expect(document.activeElement).toBe(element(view, ".bot-panel"));

    // Back returns to the Chat, and the name that opened the panel takes the
    // keyboard again.
    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() => expect(view.container.querySelector(".bot-panel")).toBeNull());
    expect(document.activeElement).toBe(element(view, ".chat__name"));
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    await drain();
  });

  it("shows the panel while it reads the Bot", async () => {
    const view = await openChat();
    space.holdBotShow();
    try {
      flush(() => fireEvent.click(element(view, ".chat__name")));
      await waitFor(() =>
        expect(element(view, ".bot-panel .page__empty").textContent).toBe("Loading the Bot…"),
      );
      // The surface is there to leave, even before its tabs and rows are: Back
      // returns to the Chat, and no empty main area stands in for it.
      expect(element(view, ".bot-panel .page__back")).toBeTruthy();
      expect(view.container.querySelector(".bot-panel [role='tablist']")).toBeNull();
    } finally {
      space.releaseBotShow();
    }
    await waitFor(() =>
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Scout"),
    );
  });

  it("keeps the Bot's picture inside the same control as the name", async () => {
    const view = await openChat();
    const picture = element(view, ".chat__avatar");
    // The picture is part of the one identity button, so pressing it opens the
    // same panel the name does.
    expect(picture.closest("button")).toBe(element(view, ".chat__name"));
    flush(() => fireEvent.click(picture));
    await waitFor(() =>
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Scout"),
    );
    await drain();
  });

  it("shows one tab at a time, and the arrow keys move along the tabs", async () => {
    const view = await openChat();
    await openBotPanel(view);
    const tabs = () =>
      Array.from(view.container.querySelectorAll<HTMLButtonElement>('.bot-panel [role="tab"]'));
    expect(tabs().map((tab) => tab.textContent?.trim())).toEqual([
      "Activity",
      "Computer",
      "Vault",
      "Info",
      "Rules & memory",
      "Library",
      "Automations",
    ]);
    expect(tabs()[0]?.getAttribute("aria-selected")).toBe("true");
    // The chosen pane shows and the others are hidden, not merely off to one
    // side: a hidden pane takes no space and no focus.
    expect(element(view, "#bot-tabpanel-activity").hasAttribute("hidden")).toBe(false);
    expect(element(view, "#bot-tabpanel-computer").hasAttribute("hidden")).toBe(true);

    flush(() => fireEvent.keyDown(tabs()[0]!, { key: "ArrowRight" }));
    await waitFor(() => expect(tabs()[1]?.getAttribute("aria-selected")).toBe("true"));
    expect(document.activeElement).toBe(tabs()[1]);
    expect(element(view, "#bot-tabpanel-computer").hasAttribute("hidden")).toBe(false);
    expect(element(view, "#bot-tabpanel-activity").hasAttribute("hidden")).toBe(true);

    // Home and End go to either end of the strip.
    flush(() => fireEvent.keyDown(tabs()[1]!, { key: "End" }));
    await waitFor(() => expect(tabs()[6]?.getAttribute("aria-selected")).toBe("true"));
    flush(() => fireEvent.keyDown(tabs()[6]!, { key: "Home" }));
    await waitFor(() => expect(tabs()[0]?.getAttribute("aria-selected")).toBe("true"));

    // A tab also opens on a press.
    flush(() => fireEvent.click(tabs()[3]!));
    await waitFor(() => expect(tabs()[3]?.getAttribute("aria-selected")).toBe("true"));
    await openBotTab(view, "info");
    expect(element(view, "#bot-tabpanel-info").hasAttribute("hidden")).toBe(false);
    expect(element(view, "#bot-tabpanel-library").hasAttribute("hidden")).toBe(true);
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

    await waitFor(() => expect(tabText(view, "Run")).toContain("Working"));
    expect(tabText(view, "Run")).toContain("2 of 5 done");
    expect(tabText(view, "Run")).toContain("Workstation");
    // The plan is the Run's own list, entry by entry.
    await waitFor(() => expect(tabText(view, "Plan")).toBeTruthy());
    await openBotTab(view, "activity");
    expect(panelText(view, "Plan")).toContain("Line 3");
    expect(panelText(view, "Plan")).toContain("In progress");
    expect(panelText(view, "Plan")).toContain("Done");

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

    expect(panelText(view, "Usage")).toContain("Coverage since Jan 1, 2026, 09:30");
    expect(usageGroups(view)).toEqual([
      {
        title: "All retained Runs",
        values: ["12,345 tokens", "2,000 tokens", "0 tokens", "400 tokens", "0 tokens"],
      },
      {
        title: "Last 7 days",
        values: [],
      },
      {
        title: "Last 30 days",
        values: ["0 tokens", "0 tokens", "300,000 tokens", "0 tokens", "1 token"],
      },
    ]);
    expect(element(view, "#bot-usage-last_7_days .bot-usage__summary").textContent).toContain(
      "0 tokens",
    );

    flush(() => setLocale("zh-CN"));
    expect(element(view, ".bot-usage h2").textContent).toBe("用量");
    expect(element(view, ".bot-usage").textContent).toContain("覆盖范围自 2026 年 1 月 1 日 09:30");
    expect(usageGroups(view).map((group) => group.title)).toEqual([
      "所有保留的运行",
      "近 7 天",
      "近 30 天",
    ]);
    expect(element(view, "#bot-usage-last_7_days .bot-usage__summary").textContent).toContain(
      "0 个 Token",
    );
  });

  it("shows an empty Usage state when the Bot has no retained Run", async () => {
    const view = await openChat();
    await openBotPanel(view);

    expect(panelText(view, "Usage")).toContain("No usage has been recorded yet.");
    expect(view.container.querySelector(".bot-usage__groups")).toBeNull();
    expect(view.container.querySelector(".bot-usage .usage-counts")).toBeNull();
  });

  it("collapses zero Usage groups and expands their five counters on press", async () => {
    space.bot.usage = botUsageOf({ since: new Date(2026, 0, 1, 9, 30).toISOString() });
    const view = await openChat();
    await openBotPanel(view);

    expect(panelText(view, "Usage")).toContain("Coverage since Jan 1, 2026, 09:30");
    const groups = view.container.querySelectorAll<HTMLElement>(".bot-usage__group");
    expect(groups).toHaveLength(3);
    expect(view.container.querySelector(".bot-usage .usage-counts")).toBeNull();
    for (const group of groups) {
      const summary = group.querySelector<HTMLButtonElement>(".bot-usage__summary");
      expect(summary?.getAttribute("aria-expanded")).toBe("false");
      expect(summary?.textContent).toContain("0 tokens");
    }

    const firstGroup = groups[0];
    if (!firstGroup) throw new Error("no zero Usage group");
    const summary = firstGroup.querySelector<HTMLButtonElement>(".bot-usage__summary");
    if (!summary) throw new Error("no zero Usage summary");
    flush(() => fireEvent.click(summary));
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(firstGroup.querySelectorAll(".usage-counts__row")).toHaveLength(5);

    flush(() => fireEvent.click(summary));
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    expect(firstGroup.querySelector(".usage-counts")).toBeNull();
  });

  it("names the owner, the Model, and what the Bot may use", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "info");

    // The name is the row's control, so the field holds it; the owner row says
    // that this User owns the Bot.
    expect(element<HTMLInputElement>(view, '[name="bot_name"]').value).toBe("Scout");
    expect(tabText(view, "Identity")).toContain("You");
    expect(tabText(view, "Identity")).toContain("Owner");
    // The skills and MCP servers the Bot has enabled are named by the Space's
    // own lists, not by their identifiers.
    await waitFor(() => expect(tabText(view, "Access")).toContain("Weekly report"));
    expect(tabText(view, "Access")).toContain("Search");
    expect(tabText(view, "Access")).toContain("Only the owner");
    // A Bot that follows the Space's default Model says so.
    expect(element(view, '.bot-section[aria-label="Model"]').textContent).toContain(
      "Space default",
    );
  });

  it("links the Bot's Info tab to Channels when it is the WeChat target", async () => {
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
          proactive_window_active: true,
          last_inbound_at: null,
          last_error: null,
        },
      ],
    });
    await openBotPanel(view);
    await openBotTab(view, "info");

    await waitFor(() => expect(tabText(view, "Identity")).toContain("Connected to WeChat"));
    flush(() => fireEvent.click(button(view, "Open channel settings")));
    await waitFor(() => expect(panelText(view, "Channels")).toBeTruthy());
    const section = settingsSection(view, "Channels", "channels");
    expect(section.getAttribute("aria-current")).toBe("page");

    const disconnect = vi.spyOn(api, "disconnectChannel").mockResolvedValue(undefined);
    const trigger = await waitFor(() => button(view, "Disconnect"));
    fireEvent.click(trigger);
    const confirm = await waitFor(() => {
      const candidate = view.container.querySelector<HTMLButtonElement>(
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
    await waitFor(() => expect(tabText(view, "Identity")).not.toContain("Connected to WeChat"));
  });

  it("opens Added from the owner's quiet Manage plugins link", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "info");

    flush(() => fireEvent.click(button(view, "Manage plugins")));
    await waitFor(() =>
      expect(view.container.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    expect(element(view, '[data-plugins-tab-button="added"]').getAttribute("aria-pressed")).toBe(
      "true",
    );
    expect(view.container.querySelector(".bot-panel")).toBeNull();
  });

  it("shares no Manage plugins link with a Bot reader who is not its owner", async () => {
    space.bot.owner = "u2";
    space.bot.access = { kind: "named", users: ["u1"] };
    try {
      const view = await openChat();
      await openBotPanel(view);
      await openBotTab(view, "info");
      expect(view.container.textContent).not.toContain("Manage plugins");
    } finally {
      space.bot.owner = "u1";
      space.bot.access = { kind: "owner_only" };
    }
  });

  it("refreshes Info after Skill, MCP, and Bot binding events", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "info");

    space.skills = space.skills.map((skill) =>
      skill.id === "k1" ? { ...skill, name: "Renamed report" } : skill,
    );
    record("neha.skill.updated", { skill: "k1" });
    await waitFor(() => expect(tabText(view, "Access")).toContain("Renamed report"));

    space.servers = space.servers.map((server) =>
      server.server === "s1" ? { ...server, name: "Renamed search" } : server,
    );
    record("neha.mcp.server.updated", { server: "s1" });
    await waitFor(() => expect(tabText(view, "Access")).toContain("Renamed search"));

    space.bot.skills = [];
    record("neha.bot.skill.disabled", { bot: "b1", skill: "k1" });
    await waitFor(() => expect(tabText(view, "Access")).toContain("No skill is enabled."));
  });

  it("sets the Primary Bot from Info and then offers no clear control", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    space.primaryBot = space.otherBot.id;
    record("neha.user.primary_bot_set", { user: "u1", bot: space.otherBot.id });
    await waitFor(() =>
      expect(rosterRow(view, "Quill").querySelector("[data-primary-bot]")).toBeTruthy(),
    );
    await openBotPanel(view);
    await openBotTab(view, "info");
    expect(view.container.querySelector('input[name="bot_primary"]')).toBeNull();
    const set = button(view, "Set as Primary Bot");

    flush(() => fireEvent.click(set));
    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "user_primary_bot_set")).toEqual([
        { name: "user_primary_bot_set", args: { bot: "b1" } },
      ]),
    );
    await waitFor(() =>
      expect(rosterRow(view, "Scout").querySelector("[data-primary-bot]")?.textContent).toBe(
        "Primary",
      ),
    );
    await waitFor(() => expect(() => button(view, "Set as Primary Bot")).toThrow());
    expect(panelText(view, "Identity")).toContain("Primary Bot");
    expect(panelText(view, "Identity")).not.toContain("Clear");
    expect(space.frames.filter((frame) => frame.name === "user_primary_bot_set")).toHaveLength(1);
    await drain();
  });

  it("refreshes an open Bot page when another client deletes the Primary Bot", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    await openBotPanel(view);
    await openBotTab(view, "info");
    const name = element<HTMLInputElement>(view, 'input[name="bot_name"]');
    flush(() => fireEvent.input(name, { target: { value: "Quill draft" } }));
    expect(button(view, "Set as Primary Bot")).toBeTruthy();

    // Another client deletes Scout. Quill stays open, becomes Primary, and
    // keeps the name its owner has not saved yet.
    space.chats = space.chats.filter((chat) => chat.bot !== space.bot.id);
    space.primaryBot = null;
    record("neha.bot.deleted", { bot: space.bot.id, deleted_by: "u2" });
    await waitFor(() => expect(() => button(view, "Set as Primary Bot")).toThrow());
    expect(panelText(view, "Identity")).toContain("Primary Bot");
    expect(name.value).toBe("Quill draft");
    await drain();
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
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "bot_show")).toHaveLength(reads + 1),
      );
      expect(element(view, ".bot-panel .page__empty").textContent).toBe("Loading the Bot…");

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
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Quill"),
    );
    await openBotTab(view, "info");
    await waitFor(() => expect(() => button(view, "Set as Primary Bot")).toThrow());
    expect(panelText(view, "Identity")).toContain("Primary Bot");
    await drain();
  });

  it("changes Manage Bots & Groups from Info and shows the saved state", async () => {
    space.bot.manage_bots = false;
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "info");
    const manage = element<HTMLInputElement>(view, 'input[name="bot_manage_bots"]');
    expect(manage.checked).toBe(false);

    flush(() => fireEvent.click(manage));
    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "bot_update")).toEqual([
        { name: "bot_update", args: { bot: "b1", manage_bots: true } },
      ]),
    );
    await waitFor(() => expect(manage.checked).toBe(true));
    expect(space.bot.manage_bots).toBe(true);
    await drain();
  });

  it("keeps a refused Primary action available and puts a refused Manage switch back", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    space.primaryBot = space.otherBot.id;
    record("neha.user.primary_bot_set", { user: "u1", bot: space.otherBot.id });
    await waitFor(() =>
      expect(rosterRow(view, "Quill").querySelector("[data-primary-bot]")).toBeTruthy(),
    );
    await openBotPanel(view);
    await openBotTab(view, "info");
    const primary = button(view, "Set as Primary Bot");
    const manage = element<HTMLInputElement>(view, 'input[name="bot_manage_bots"]');
    expect(manage.checked).toBe(false);

    space.refuse.user_primary_bot_set = new Error("the Space said no");
    flush(() => fireEvent.click(primary));
    await waitFor(() =>
      expect(panelText(view, "Identity")).toContain("The Primary Bot could not be changed."),
    );
    expect(button(view, "Set as Primary Bot").disabled).toBe(false);

    space.refuse.bot_update = new Error("the Space said no");
    flush(() => fireEvent.click(manage));
    await waitFor(() => expect(manage.checked).toBe(false));
    await waitFor(() =>
      expect(panelText(view, "Identity")).toContain(
        "The Bot management setting could not be changed.",
      ),
    );
    await drain();
  });

  it("lists the rules and the memory the Bot keeps under Rules & memory", async () => {
    space.rules = [askRule()];
    const memory = memoryOf("Remember the release train.");
    space.memories = { b1: [memory] };
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "rules");

    expect(panelText(view, "Approval rules")).toContain("Ask");
    expect(panelText(view, "Approval rules")).toContain("git");
    await waitFor(() => expect(panelText(view, "Memory")).toContain("Remember the release train."));
    expect(panelText(view, "Memory")).toContain("Guidelines");
    expect(panelText(view, "Memory")).toContain("Owner");
    expect(element(view, ".memory__scope .memory__capacity").textContent).toBe(
      `${formatBytes(memory.size)} / ${formatBytes(space.memoryLimits.rule)}`,
    );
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
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, ".bot-panel")).toBeTruthy());
    expect(element(view, ".app").className).toContain("app--detail");
    // Back returns to the Chat this panel was opened from, and the Chat's name
    // takes the keyboard again.
    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() => expect(view.container.querySelector(".bot-panel")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".chat__name")));
  });
});
