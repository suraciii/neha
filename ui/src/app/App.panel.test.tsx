// The Bot overview and its separate settings surface.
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

function more(view: View) {
  flush(() => fireEvent.click(element(view, "button[data-bot-more], [data-bot-more] button")));
}

function advanced(view: View) {
  const trigger = element(view, "[data-bot-advanced]");
  if (trigger.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(trigger));
}

function usageGroups(view: View) {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>(".bot-usage__group")).map(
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

  it("opens an overview from the title, then settings only from the gear", async () => {
    const view = await openChat();
    // The Chat header's picture, name, and quiet chevron are one control into
    // the same panel, so the header offers one focus target.
    const control = element(view, ".chat__name");
    expect(control.querySelector(".chat__avatar")).toBeTruthy();
    expect(control.querySelector(".chat__name-chev")).toBeTruthy();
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
    expect(document.activeElement).toBe(element(view, ".computer__settings"));
    flush(() => fireEvent.click(element(view, ".computer__close")));
    expect(document.activeElement).toBe(element(view, ".chat__name"));
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    await drain();
  });

  it("shows the panel while it reads the Bot", async () => {
    const view = await openChat();
    space.holdBotShow();
    try {
      flush(() => fireEvent.click(element(view, ".chat__bot-settings")));
      await waitFor(() =>
        expect(element(view, ".bot-panel .page__empty").textContent).toBe("Loading the Bot…"),
      );
      // The surface is there to leave, even before its rows are: Back
      // returns to the Chat, and no empty main area stands in for it.
      expect(element(view, ".bot-panel .page__back")).toBeTruthy();
      expect(view.baseElement.querySelector("[data-bot-home]")).toBeNull();
    } finally {
      space.releaseBotShow();
    }
    await waitFor(() =>
      expect(element<HTMLInputElement>(view, '[name="bot_name"]').value).toBe("Scout"),
    );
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

  it("keeps advanced settings and run diagnostics out of the everyday controls", async () => {
    const view = await openChat();
    await openBotPanel(view);
    expect(element(view, "[data-bot-advanced]").getAttribute("aria-expanded")).toBe("false");
    expect(element(view, '[data-bot-tab="memory"]')).toBeTruthy();
    expect(element(view, '[data-bot-tab="share"]')).toBeTruthy();
    expect(view.queryByText("Usage & runs")).toBeNull();
    expect(view.container.querySelector(".bot-usage")).toBeNull();
    await openBotTab(view, "activity");
    expect(element(view, ".bot-usage")).toBeTruthy();
    await openBotTab(view, "info");
    expect(element(view, "[data-bot-home]")).toBeTruthy();
    expect(view.container.querySelector(".bot-usage")).toBeNull();
  });

  it("keeps the draft visible if leaving settings would lose a refused write", async () => {
    const view = await openChat();
    await openBotPanel(view);
    const release = space.holdCommand("bot_update");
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
    await waitFor(() => expect(panelText(view, "Run")).toContain("Working"));
    expect(panelText(view, "Run")).toContain("2 of 5 done");
    expect(panelText(view, "Run")).toContain("Workstation");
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
    await openBotTab(view, "activity");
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
    await openBotTab(view, "activity");
    expect(panelText(view, "Usage")).toContain("No usage has been recorded yet.");
    expect(view.baseElement.querySelector(".bot-usage__groups")).toBeNull();
    expect(view.baseElement.querySelector(".bot-usage .usage-counts")).toBeNull();
  });

  it("collapses zero Usage groups and expands their five counters on press", async () => {
    space.bot.usage = botUsageOf({ since: new Date(2026, 0, 1, 9, 30).toISOString() });
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "activity");
    expect(panelText(view, "Usage")).toContain("Coverage since Jan 1, 2026, 09:30");
    const groups = view.baseElement.querySelectorAll<HTMLElement>(".bot-usage__group");
    expect(groups).toHaveLength(3);
    expect(view.baseElement.querySelector(".bot-usage .usage-counts")).toBeNull();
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

  it("names the Bot and puts the enabled tools on their own page", async () => {
    const view = await openChat();
    await openBotPanel(view);
    expect(element<HTMLInputElement>(view, '[name="bot_name"]').value).toBe("Scout");
    expect(element(view, "[data-bot-home]").textContent).toContain("Space default");
    await openBotTab(view, "tools");
    // The skills and MCP servers the Bot has enabled are named by the Space's
    // own lists, not by their identifiers.
    expect(element(view, "[data-bot-page]").textContent).toContain("Weekly report");
    expect(element(view, "[data-bot-page]").textContent).toContain("Search");
  });

  it("links to Channels only while the Bot is the WeChat target", async () => {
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

  it("opens Added from the owner's quiet Manage plugins link", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "tools");

    flush(() => fireEvent.click(button(view, "Manage plugins")));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    expect(element(view, ".library__head h1").textContent).toBe("Added");
    expect(view.baseElement.querySelector(".bot-panel")).toBeNull();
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
      expect(element(view, "[data-bot-page]").textContent).toContain("No skill is enabled."),
    );
  });

  it("sets the Primary Bot from its menu and then offers no clear control", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    space.primaryBot = space.otherBot.id;
    record("neha.user.primary_bot_set", { user: "u1", bot: space.otherBot.id });
    await waitFor(() =>
      expect(rosterRow(view, "Quill").querySelector("[data-primary-bot]")).toBeTruthy(),
    );
    await openBotPanel(view);
    more(view);
    expect(view.baseElement.querySelector('input[name="bot_primary"]')).toBeNull();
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
    more(view);
    expect(view.queryByRole("menuitem", { name: "Set as Primary Bot" })).toBeNull();
    expect(view.queryByRole("menuitem", { name: /Clear/ })).toBeNull();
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
    const name = element<HTMLInputElement>(view, 'input[name="bot_name"]');
    flush(() => fireEvent.input(name, { target: { value: "Quill draft" } }));
    more(view);
    expect(button(view, "Set as Primary Bot")).toBeTruthy();

    // Another client deletes Scout. Quill stays open, becomes Primary, and
    // keeps the name its owner has not saved yet.
    space.chats = space.chats.filter((chat) => chat.bot !== space.bot.id);
    space.primaryBot = null;
    record("neha.bot.deleted", { bot: space.bot.id, deleted_by: "u2" });
    await waitFor(() => expect(() => button(view, "Set as Primary Bot")).toThrow());
    expect(view.baseElement.textContent).toContain("Primary Bot");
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
      flush(() => fireEvent.click(element(view, ".chat__bot-settings")));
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
      expect(element<HTMLInputElement>(view, '[name="bot_name"]').value).toBe("Quill"),
    );
    more(view);
    await waitFor(() => expect(() => button(view, "Set as Primary Bot")).toThrow());
    expect(view.baseElement.textContent).toContain("Primary Bot");
    await drain();
  });

  it("changes Manage Bots & Groups in advanced settings and shows the saved state", async () => {
    space.bot.manage_bots = false;
    const view = await openChat();
    await openBotPanel(view);
    advanced(view);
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
    advanced(view);
    more(view);
    const primary = button(view, "Set as Primary Bot");
    const manage = element<HTMLInputElement>(view, 'input[name="bot_manage_bots"]');
    expect(manage.checked).toBe(false);

    space.refuse.user_primary_bot_set = new Error("the Space said no");
    flush(() => fireEvent.click(primary));
    await waitFor(() =>
      expect(element(view, ".bot-panel").textContent).toContain(
        "The Primary Bot could not be changed.",
      ),
    );
    more(view);
    expect(button(view, "Set as Primary Bot").disabled).toBe(false);
    fireEvent.keyDown(document, { key: "Escape" });

    space.refuse.bot_update = new Error("the Space said no");
    flush(() => fireEvent.click(manage));
    await waitFor(() => expect(manage.checked).toBe(false));
    await waitFor(() =>
      expect(element(view, ".bot-panel").textContent).toContain(
        "The Bot management setting could not be changed.",
      ),
    );
    await drain();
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
    await openBotPanel(view);
    expect(element(view, ".app").className).toContain("app--detail");
    // Back restores the actual control which opened settings.
    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".bot-panel")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".chat__bot-settings")));
  });
});
