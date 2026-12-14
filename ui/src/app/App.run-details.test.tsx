// The opt-in Run details reader: quiet by default, reachable from a Bot reply,
// an activity row, or Recent runs, and closed without losing the surface below.
import { fireEvent, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Group, Message } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { setRunDetailsEnabled } from "@/shared/lib/runDetails";
import { runListItem, runTraceResult, space } from "@/test/fakeSpace";
import {
  element,
  mobile,
  openBotPanel,
  openBotTab,
  openChat,
  openSettingsSection,
  renderApp,
  rosterRow,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

beforeEach(() => setRunDetailsEnabled(false));
afterEach(() => setRunDetailsEnabled(false));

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

function enable() {
  flush(() => setRunDetailsEnabled(true));
}

function inspectionFrames() {
  return space.frames.filter((frame) =>
    ["run_list", "run_trace", "run_item_detail"].includes(frame.name),
  );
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
  it("places the browser-local preference with Appearance and Language and applies it at once", async () => {
    space.messages = [reply()];
    const view = await openChat();
    await openSettingsSection(view, "Preferences", "preferences");
    const input = element<HTMLInputElement>(view, 'input[name="run_details"]');
    const group = input.closest(".settings-group");
    const language = view.baseElement
      .querySelector('select[name="language"]')
      ?.closest(".settings-group");
    const sending = view.baseElement
      .querySelector(".settings-fold__summary")
      ?.closest(".settings-group");
    expect(group).toBeTruthy();
    expect(group).toBe(language);
    expect(sending).toBeTruthy();
    expect(
      (group?.compareDocumentPosition(sending as Element) ?? 0) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(input.getAttribute("role")).toBe("switch");
    expect(input.checked).toBe(false);
    expect(input.getAttribute("aria-checked")).toBe("false");
    flush(() => fireEvent.click(input));
    expect(input.checked).toBe(true);
    expect(input.getAttribute("aria-checked")).toBe("true");
    expect(localStorage.getItem("neha.run_details")).toBe("true");
    expect(space.frames.some((frame) => frame.name === "preference_set")).toBe(false);
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__run-entry")).toBeTruthy());
  });

  it("keeps every entry and Run read out of the default client", async () => {
    space.messages = [reply()];
    space.runs.r1 = { status: "failed", error: "it broke" };
    space.statuses[space.chat.id] = "failed";
    space.activeRuns[space.chat.id] = null;
    const view = await openChat();

    expect(view.baseElement.querySelector(".chat__run-entry")).toBeNull();
    expect(view.baseElement.querySelector(".activity__details")).toBeNull();
    await openBotPanel(view);
    await openBotTab(view, "activity");
    expect(view.baseElement.querySelector(".bot-recent-runs")).toBeNull();
    expect(inspectionFrames()).toEqual([]);
  });

  it("shows a reply entry only when its Run has something to read", async () => {
    enable();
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

    const entries = view.baseElement.querySelectorAll<HTMLButtonElement>(".chat__run-entry");
    expect(entries).toHaveLength(1);
    expect(entries[0]?.getAttribute("aria-label")).toBe("View process");
    expect(entries[0]?.getAttribute("title")).toBe("View process");
    expect(entries[0]?.closest("[data-message]")?.getAttribute("data-message")).toBe("m3");
    const trigger = entries[0];
    if (!trigger) throw new Error("no View process entry");
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    await waitFor(() =>
      expect(element(view, ".run-details__title").textContent).toBe("Run details"),
    );
    expect(inspectionFrames()).toEqual([
      { name: "run_trace", args: { run: "r1", direction: "backward", limit: 20 } },
    ]);

    flush(() => fireEvent.click(element(view, ".run-details__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("opens the same reader from an expanded ActivityCard", async () => {
    enable();
    space.messages = [reply()];
    space.runs.r1 = { status: "cancelled" };
    space.statuses[space.chat.id] = "failed";
    space.activeRuns[space.chat.id] = null;
    space.runTraces.r1 = runTraceResult(runListItem({ status: "cancelled" }));
    const view = await openChat();
    await waitFor(() => expect(view.baseElement.querySelector(".activity--stopped")).toBeTruthy());
    expect(view.baseElement.querySelector(".activity__details")).toBeNull();

    flush(() => fireEvent.click(element(view, ".activity__head")));
    const trigger = element<HTMLButtonElement>(view, ".activity__details");
    expect(trigger.textContent).toBe("View details");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(view.baseElement.querySelector(".activity--stopped")).toBeTruthy();
  });

  it("places Recent runs between the current Run and Usage and opens a row", async () => {
    enable();
    space.groups = [groupFixture()];
    space.runList = [
      runListItem({ run: "r1", duration_ms: 1_000 }),
      runListItem({ run: "r2", chat: "g1", origin: "user", duration_ms: 65_000 }),
      runListItem({ run: "r3", origin: "standing_work", action_count: 4 }),
    ];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "activity");
    await waitFor(() => expect(view.baseElement.querySelector(".bot-recent-runs")).toBeTruthy());

    const headings = Array.from(
      view.baseElement.querySelectorAll(".bot-panel .bot-section > h2"),
    ).map((heading) => heading.textContent);
    expect(headings).toEqual(["Run", "Recent runs", "Usage"]);
    expect(inspectionFrames()).toEqual([{ name: "run_list", args: { bot: "b1", limit: 20 } }]);
    const rows = Array.from(view.baseElement.querySelectorAll(".bot-recent-runs__row"));
    expect(rows.map((row) => row.querySelector(".bot-recent-runs__origin")?.textContent)).toEqual([
      "Chat",
      "Group",
      "Automatic task",
    ]);
    expect(rows[0]?.textContent).toContain("1 call");
    expect(rows[0]?.textContent).toContain("Succeeded");
    expect(rows[0]?.querySelector(".bot-recent-runs__chev svg")).toBeTruthy();
    expect(rows[2]?.textContent).toContain("4 calls");

    const trigger = rows[0] as HTMLButtonElement;
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(view.baseElement.querySelector(".bot-panel")).toBeTruthy();
    expect(view.baseElement.querySelector(".bot-recent-runs")).toBeTruthy();
    flush(() => fireEvent.click(element(view, ".run-details__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("loads an older Recent runs page with before_seq", async () => {
    enable();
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
      { name: "run_list", args: { bot: "b1", limit: 20 } },
      { name: "run_list", args: { bot: "b1", limit: 20, before_seq: "older" } },
    ]);
  });

  it("reads Recent runs only when Usage & runs is opened", async () => {
    enable();
    space.runList = [runListItem()];
    const view = await openChat();
    expect(inspectionFrames()).toEqual([]);
    await openBotPanel(view);
    expect(inspectionFrames()).toEqual([]);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".bot-recent-runs__row")).toBeTruthy(),
    );
    expect(inspectionFrames()).toHaveLength(1);
    await openBotTab(view, "info");
    expect(view.baseElement.querySelector(".bot-recent-runs")).toBeNull();
    expect(inspectionFrames()).toHaveLength(1);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".bot-recent-runs__row")).toBeTruthy(),
    );
    expect(inspectionFrames()).toHaveLength(2);
  });

  it("keeps a failed Recent runs read recoverable with Retry", async () => {
    enable();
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

  it("keeps the Chat's scroll and restores focus after Back", async () => {
    enable();
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();
    const stream = element<HTMLElement>(view, ".chat__stream");
    stream.scrollTop = 240;
    const trigger = element<HTMLButtonElement>(view, ".chat__run-entry");
    trigger.focus();
    const historyLength = history.length;
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    expect(history.length).toBe(historyLength);
    flush(() => fireEvent.click(element(view, ".run-details__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(element(view, ".chat__stream")).toBe(stream);
    expect(stream.scrollTop).toBe(240);
    expect(document.activeElement).toBe(trigger);
  });

  it("opens inside the main area so the roster stays beside the reader", async () => {
    enable();
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    space.extraBots.push(space.otherBot);
    const view = await openChat();
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__run-entry")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeTruthy());
    // The reader covers the main area only; the roster is still the app's
    // navigation and keeps the reader inside the Chat's column.
    expect(element(view, ".main").contains(element(view, ".run-details"))).toBe(true);
    expect(element(view, ".roster")).toBeTruthy();
    expect(element(view, ".chat__run-entry")).toBeTruthy();
    // The covered Chat is inert; the Roster beside the reader is not.
    expect(element(view, ".main").querySelector("[inert]")).toBeTruthy();
    expect(element(view, ".roster").hasAttribute("inert")).toBe(false);
  });

  it("dismisses the old reader when the Roster opens another Chat", async () => {
    history.replaceState(null, "", "/");
    enable();
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    space.extraBots.push(space.otherBot);
    const view = await openChat();
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__run-entry")));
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
    enable();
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
    flush(() => fireEvent.click(element(view, ".run-details__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(history.state?.nehaRunDetails).toBeUndefined();
  });

  it("opens a Subagent run and returns to its parent reader", async () => {
    enable();
    space.messages = [reply()];
    parentAndChildTraces();
    const view = await openChat();
    const trigger = element<HTMLButtonElement>(view, ".chat__run-entry");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(element(view, '[data-run-details-subagent="r2"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-run-details-subagent="r2"]')));
    await waitFor(() =>
      expect(inspectionFrames().filter((frame) => frame.name === "run_trace")).toHaveLength(2),
    );
    expect(view.baseElement.querySelector('[data-run-details-subagent="r2"]')).toBeNull();
    flush(() => fireEvent.click(element(view, "[data-run-details-back]")));
    await waitFor(() => expect(element(view, '[data-run-details-subagent="r2"]')).toBeTruthy());
    // The parent remounts, so its stable Back is the focus fallback for the
    // child row's disconnected node.
    expect(document.activeElement).toBe(element(view, "[data-run-details-back]"));
    flush(() => fireEvent.click(element(view, "[data-run-details-back]")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("keeps one phone history entry while moving between parent and Subagent", async () => {
    history.replaceState(null, "", "/");
    mobile();
    enable();
    space.messages = [reply()];
    parentAndChildTraces();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    const trigger = await view.findByRole("button", { name: "Message actions" });
    flush(() => fireEvent.click(trigger));
    const process = await screen.findByRole("menuitem", { name: "View process" });
    flush(() => fireEvent.click(process));
    await waitFor(() => expect(element(view, '[data-run-details-subagent="r2"]')).toBeTruthy());
    const before = history.length;
    flush(() => fireEvent.click(element(view, '[data-run-details-subagent="r2"]')));
    await waitFor(() =>
      expect(inspectionFrames().filter((frame) => frame.name === "run_trace")).toHaveLength(2),
    );
    expect(history.length).toBe(before);
    expect(history.state?.nehaRunDetails).toBe("r2");
    flush(() => fireEvent.click(element(view, "[data-run-details-back]")));
    await waitFor(() => expect(element(view, '[data-run-details-subagent="r2"]')).toBeTruthy());
    expect(history.length).toBe(before);
    expect(history.state?.nehaRunDetails).toBe("r1");
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it("names the preference and recent-run states in Chinese", async () => {
    enable();
    flush(() => setLocale("zh-CN"));
    space.messages = [reply()];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = await openChat();
    expect(element(view, ".chat__run-entry").getAttribute("aria-label")).toBe("查看过程");
    await openBotPanel(view);
    await openBotTab(view, "activity");
    await waitFor(() =>
      expect(element(view, "#bot-recent-runs-title").textContent).toBe("最近运行"),
    );
    expect(element(view, ".bot-recent-runs .rows__empty").textContent).toBe("暂无运行。");
  });
});
