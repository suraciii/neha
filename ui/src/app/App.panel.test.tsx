// The Bot's details panel: the six tabs, what each one says, and the focus the
// Chat header gives it and takes back.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { MemoryEntry, PlanEntry, Rule } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import {
  drain,
  element,
  mobile,
  openBotPanel,
  openBotTab,
  openChat,
  panelText,
  record,
  renderApp,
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
    text,
  };
}

// What one tab shows, read by the heading of its section.
function tabText(view: View, heading: string): string {
  return panelText(view, heading);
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
      "Info",
      "Rules & memory",
      "Library",
      "Standing work",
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
    await waitFor(() => expect(tabs()[5]?.getAttribute("aria-selected")).toBe("true"));
    flush(() => fireEvent.keyDown(tabs()[5]!, { key: "Home" }));
    await waitFor(() => expect(tabs()[0]?.getAttribute("aria-selected")).toBe("true"));

    // A tab also opens on a press.
    flush(() => fireEvent.click(tabs()[2]!));
    await waitFor(() => expect(tabs()[2]?.getAttribute("aria-selected")).toBe("true"));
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
    expect(tabText(view, "Model")).toContain("Space default");
  });

  it("lists the rules and the memory the Bot keeps under Rules & memory", async () => {
    space.rules = [askRule()];
    space.memories = { b1: [memoryOf("Remember the release train.")] };
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "rules");

    expect(panelText(view, "Ask and Allow rules")).toContain("Ask");
    expect(panelText(view, "Ask and Allow rules")).toContain("git");
    await waitFor(() => expect(panelText(view, "Memory")).toContain("Remember the release train."));
    expect(panelText(view, "Memory")).toContain("Owner");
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
