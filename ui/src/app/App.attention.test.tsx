// Cross-surface `<App />` coordination for Space-wide attention: quiet zero
// state, cross-surface sheet -> Group Thread / Board Library / Settings Computer
// detail / PageViewer handoffs, Take control screen-claim and rollback, and
// mobile history unwind.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ScreenCallbacks } from "@/pages/chat/model/screen";
import type {
  BoardTaskOutcome,
  BoardView,
  Chat,
  Group,
  PageView,
  QuestionView,
} from "@/shared/api";
import { pageOf, space } from "@/test/fakeSpace";
import { element, mobile, openChat, renderApp, rosterRow, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const screens = vi.hoisted(() => ({
  opened: [] as string[],
  claims: [] as string[],
}));

vi.mock("@/pages/chat/model/screen", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/pages/chat/model/screen")>()),
  openScreen: (_target: HTMLElement, bot: string, callbacks: ScreenCallbacks) => {
    screens.opened.push(bot);
    queueMicrotask(() => callbacks.onState("live", null));
    return {
      claim: () => screens.claims.push(bot),
      release: () => {},
      send: () => {},
      close: () => {},
    };
  },
}));

useView();

const LAST_ACTIVE_KEY = "neha.attention.lastActive.v1:u1";

afterEach(() => {
  localStorage.removeItem(LAST_ACTIVE_KEY);
  screens.opened.length = 0;
  screens.claims.length = 0;
});

function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: ["b2"],
    tags: ["launch"],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
    ],
    archived: false,
    ...overrides,
  };
}

function groupFixture(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post", subscription: "mentions" },
    ],
    status: "idle",
    active_runs: [],
  };
}

function question(id: string, chat: string, text = "Which environment?"): QuestionView {
  return {
    question: id,
    answer: null,
    message: `m-${id}`,
    run: `r-${id}`,
    chat,
    bot: "b1",
    acting: "u1",
    step: 1,
    index: 0,
    call: `call-${id}`,
    input: { text, options: ["Staging", "Production"] },
    decision: null,
    expired: false,
    expires_at: null,
    closed: false,
    seq: "1",
  };
}

function outcome(overrides: Partial<BoardTaskOutcome> = {}): BoardTaskOutcome {
  return {
    board: "board1",
    board_name: "Launch Board",
    task: "t1",
    thread: "th1",
    title: "Prepare launch",
    state: "completed",
    result_hint: "Done",
    files: [],
    pages: [],
    at: "2026-01-01T09:00:00.000Z",
    seq: "10",
    ...overrides,
  };
}

function pageFixture(): PageView {
  return pageOf({ id: "pg1", chat: "board1", title: "Launch Report", owner: "u1" });
}

function item(view: View, key: string): HTMLElement {
  const found = view.baseElement.querySelector<HTMLElement>(`[data-attention-item="${key}"]`);
  if (!found) throw new Error(`no attention item ${key}`);
  return found;
}

function chatHeaderButton(view: View, name: string): HTMLButtonElement {
  const main = within(view.container).getByRole("main");
  const heading = within(main).getByRole("heading", { level: 1 });
  const btn = within(heading).getByRole<HTMLButtonElement>("button");
  if (!btn.textContent?.includes(name)) {
    throw new Error(`expected chat heading to contain ${name}, got ${btn.textContent}`);
  }
  return btn;
}

function framesNamed(name: string) {
  return space.frames.filter((frame) => frame.name === name);
}

function away() {
  localStorage.setItem(LAST_ACTIVE_KEY, String(Date.now() - 16 * 60_000));
}

function sheetDialog(): HTMLElement {
  return screen.getByRole("dialog", { name: "Waiting and progress" });
}

function querySheetDialog(): HTMLElement | null {
  return screen.queryByRole("dialog", { name: "Waiting and progress" });
}

describe("App cross-surface attention coordination", () => {
  beforeEach(() => {
    localStorage.removeItem(LAST_ACTIVE_KEY);
  });

  it("leaves the roster and the Primary Bot Chat completely silent at zero", async () => {
    const view = await openChat();
    await waitFor(() => expect(space.asked).toContain("attention_list"));
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(framesNamed("digest_snapshot")).toHaveLength(0);
  });

  it("groups a Group Task outcome under its Group and opens its Thread", async () => {
    space.groups = [groupFixture()];
    space.recentOutcomes = [
      outcome({
        board: "g1",
        board_name: "Launch",
        task: "t-group-done",
        thread: "th-group-done",
        title: "Finished in group",
      }),
      outcome({
        board: "g1",
        board_name: "Launch",
        task: "t-group-failed",
        thread: "th-group-failed",
        title: "Failed in group",
        state: "failed",
        result_hint: "boom",
      }),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    const sheet = await waitFor(() => sheetDialog());
    expect(sheet.textContent).toContain("Launch");
    expect(sheet.textContent).not.toContain("Boards");

    flush(() =>
      fireEvent.click(
        within(item(view, "task:t-group-failed:10")).getByRole("button", { name: "Open task" }),
      ),
    );
    await waitFor(() => expect(chatHeaderButton(view, "Launch")).toBeTruthy());
    await waitFor(() =>
      expect(
        space.frames.some(
          (frame) =>
            frame.name === "conversation_read" &&
            (frame.args as { thread?: string } | undefined)?.thread === "th-group-failed",
        ),
      ).toBe(true),
    );

    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(sheetDialog()).toBeTruthy());
    const completed = view.baseElement.querySelector<HTMLElement>(
      '[data-completed-task="t-group-done"]',
    );
    if (!completed) throw new Error("completed group outcome missing");
    flush(() => fireEvent.click(within(completed).getByRole("button", { name: "Open task" })));
    await waitFor(() =>
      expect(
        space.frames.some(
          (frame) =>
            frame.name === "conversation_read" &&
            (frame.args as { thread?: string } | undefined)?.thread === "th-group-done",
        ),
      ).toBe(true),
    );
  });

  it("closes the sheet, opens the Bot's Chat, and claims the screen on Take control", async () => {
    space.chats.push({ id: "h2", owner: "u1", bot: "b2" } as unknown as Chat);
    space.otherBot.computer = "p5";
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting" };
    space.waiting.r2 = {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q2",
    };
    const view = await openChat();
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "q2")).toBeTruthy());

    const take = within(item(view, "q2")).getByRole<HTMLButtonElement>("button", {
      name: "Take control",
    });
    await waitFor(() => expect(take.disabled).toBe(false));
    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r2", request: "q2", take_control: true }]),
    );
    await waitFor(() => expect(querySheetDialog()).toBeNull());
    await waitFor(() => expect(chatHeaderButton(view, "Quill")).toBeTruthy());
    await waitFor(() => expect(screens.opened).toEqual(["b2"]));
    await waitFor(() => expect(screens.claims).toEqual(["b2"]));
  });

  it("keeps the sheet open and claims nothing when Take control is stale", async () => {
    space.chats.push({ id: "h2", owner: "u1", bot: "b2" } as unknown as Chat);
    space.otherBot.computer = "p5";
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting" };
    space.waiting.r2 = {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q2",
    };
    space.controlRequestReply = { status: "stale_request", run_status: "running", waiting: null };
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "q2")).toBeTruthy());
    const before = framesNamed("attention_list").length;
    const take = within(item(view, "q2")).getByRole<HTMLButtonElement>("button", {
      name: "Take control",
    });
    await waitFor(() => expect(take.disabled).toBe(false));

    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(within(sheetDialog()).getByRole("alert").textContent).toContain(
        "This request changed",
      ),
    );
    expect(sheetDialog()).toBeTruthy();
    expect(chatHeaderButton(view, "Scout")).toBeTruthy();
    expect(screens.opened).toEqual([]);
    expect(screens.claims).toEqual([]);
    await waitFor(() => expect(framesNamed("attention_list").length).toBeGreaterThan(before));
  });

  it("keeps the sheet open when Take control was already resolved", async () => {
    space.chats.push({ id: "h2", owner: "u1", bot: "b2" } as unknown as Chat);
    space.otherBot.computer = "p5";
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting" };
    space.waiting.r2 = {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q2",
    };
    space.controlRequestReply = {
      status: "already_resolved",
      run_status: "running",
      waiting: null,
    };
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "q2")).toBeTruthy());
    const take = within(item(view, "q2")).getByRole<HTMLButtonElement>("button", {
      name: "Take control",
    });
    await waitFor(() => expect(take.disabled).toBe(false));

    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(within(sheetDialog()).getByRole("alert").textContent).toContain(
        "This request changed",
      ),
    );
    expect(sheetDialog()).toBeTruthy();
    expect(chatHeaderButton(view, "Scout")).toBeTruthy();
    expect(screens.opened).toEqual([]);
    expect(screens.claims).toEqual([]);
  });

  it("withdraws the acceptance when the Bot's Chat cannot open", async () => {
    space.chats.push({ id: "h2", owner: "u1", bot: "b2" } as unknown as Chat);
    space.otherBot.computer = "p5";
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting" };
    space.waiting.r2 = {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q2",
    };
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "q2")).toBeTruthy());
    space.chatDelay = async () => {
      throw new Error("offline");
    };
    const take = within(item(view, "q2")).getByRole<HTMLButtonElement>("button", {
      name: "Take control",
    });
    await waitFor(() => expect(take.disabled).toBe(false));

    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(space.takeovers).toEqual([
        { run: "r2", request: "q2", take_control: true },
        { run: "r2", request: "q2", take_control: false },
      ]),
    );
    await waitFor(() =>
      expect(within(sheetDialog()).getByRole("alert").textContent).toContain(
        "Take control is unavailable",
      ),
    );
    expect(sheetDialog()).toBeTruthy();
    expect(screens.opened).toEqual([]);
    expect(screens.claims).toEqual([]);
  });

  it("replaces the sheet entry when Take control opens the Bot's Chat on a phone", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats.push({ id: "h2", owner: "u1", bot: "b2" } as unknown as Chat);
    space.otherBot.computer = "p5";
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting" };
    space.waiting.r2 = {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q2",
    };
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "q2")).toBeTruthy());
    expect(history.state?.nehaBoardInbox).toBe(true);

    const take = within(item(view, "q2")).getByRole<HTMLButtonElement>("button", {
      name: "Take control",
    });
    await waitFor(() => expect(take.disabled).toBe(false));
    flush(() => fireEvent.click(take));
    await waitFor(() => expect(querySheetDialog()).toBeNull());
    await waitFor(() => expect(chatHeaderButton(view, "Quill")).toBeTruthy());
    await waitFor(() => expect(screens.opened).toEqual(["b2"]));
    await waitFor(() => expect(screens.claims).toEqual(["b2"]));
    expect(history.state?.nehaBoardInbox).not.toBe(true);
    expect(history.state?.chat).toBe("h2");

    history.back();
    await waitFor(() => expect(history.state?.nehaScreen).toBeUndefined());
    expect(querySheetDialog()).toBeNull();
    await waitFor(() => expect(chatHeaderButton(view, "Quill")).toBeTruthy());
    history.back();
    await waitFor(() => expect(history.state?.chat).toBeUndefined());
    expect(querySheetDialog()).toBeNull();
    expect(history.state?.nehaBoardInbox).not.toBe(true);
  });

  it("surfaces a Computer that needs an update, lists available ones quietly, and opens its detail", async () => {
    space.computerUpdateNotices = [
      {
        computer_id: space.computer.id,
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-secret-1",
        missing_capabilities: ["computer_mcp"],
        update_capability: { kind: "manual_only", reason: "legacy_daemon" },
      },
      {
        computer_id: space.otherComputer.id,
        name: "Laptop",
        status: "update_available",
        target_version: "2099.12.99",
        target_build_id: "build-secret-2",
        missing_capabilities: ["computer_mcp"],
      },
    ];
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-attention-inbox]").getAttribute("aria-label")).toBe(
        "Computer needs an update",
      ),
    );
    expect(element(view, "[data-attention-inbox]").textContent).toBe("");

    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    const sheet = await waitFor(() => sheetDialog());
    expect(sheet.textContent).toContain("Computers");
    const required = sheet.querySelector<HTMLElement>('[data-computer-update="p1"]');
    const available = sheet.querySelector<HTMLElement>('[data-computer-update="p9"]');
    expect(required?.textContent).toContain("Needs update");
    expect(required?.textContent).toContain(
      "Neha on this computer needs an update before it can connect.",
    );
    expect(available?.textContent).toContain("Update available");
    expect(available?.textContent).toContain(
      "Update available. Computer MCP unavailable until this computer updates.",
    );
    expect(sheet.textContent).not.toContain("2099.12.99");
    expect(sheet.textContent).not.toContain("build-secret-2");

    const open = sheet.querySelector<HTMLButtonElement>('[data-open-computer="p1"]');
    if (!open) throw new Error("no Open computer action");
    flush(() => fireEvent.click(open));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-computer="p1"]')).toBeTruthy(),
    );
    expect(querySheetDialog()).toBeNull();
  });

  it("links deliverables and opens the waiting sheet from the card", async () => {
    space.boards = [boardFixture()];
    space.pages = [pageFixture()];
    space.recentOutcomes = [
      outcome({
        task: "t1",
        files: [{ id: "f1", name: "report.txt" }],
        pages: [{ id: "pg1", title: "Launch Report" }],
      }),
      outcome({ task: "t2", title: "Second" }),
    ];
    space.digestSnapshot = {
      summary: "Two tasks finished.",
      summary_source: "model",
      fingerprint: "fp-1",
    };
    away();
    const view = await openChat();
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeTruthy());

    const file = view.baseElement.querySelector<HTMLAnchorElement>('[data-digest-file="f1"]');
    expect(file?.getAttribute("href")).toBe("/api/files/f1");
    expect(file?.getAttribute("download")).toBe("report.txt");
    expect(file?.getAttribute("target")).toBeNull();
    expect(file?.textContent).toContain("report.txt");

    flush(() => fireEvent.click(element(view, '[data-digest-page="pg1"]')));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Launch Report" })).toBeTruthy());

    flush(() => fireEvent.click(element(view, "[data-digest-open]")));
    const sheet = await waitFor(() => sheetDialog());
    flush(() => fireEvent.click(within(sheet).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(querySheetDialog()).toBeNull());
    expect(framesNamed("digest_ack")).toHaveLength(1);
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
  });

  it("marks the shown outcomes seen when the phone's Back closes the sheet", async () => {
    history.replaceState(null, "");
    mobile();
    space.recentOutcomes = [
      outcome({ task: "t1", seq: "10" }),
      outcome({ task: "t2", seq: "20", title: "Second" }),
    ];
    space.digestSnapshot = {
      summary: "Two tasks finished while you were away.",
      summary_source: "model",
      fingerprint: "fp-back",
    };
    away();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-digest-open]")));
    await waitFor(() => expect(sheetDialog()).toBeTruthy());
    expect(history.state?.nehaBoardInbox).toBe(true);

    history.back();
    await waitFor(() => expect(querySheetDialog()).toBeNull());
    await waitFor(() => expect(framesNamed("digest_ack")).toHaveLength(1));
    expect(framesNamed("digest_ack")[0]?.args).toEqual({ up_to_seq: "20" });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull(),
    );
  });

  it("opens a Group Task from the sheet without leaving the inbox in the phone history", async () => {
    history.replaceState(null, "");
    mobile();
    space.groups = [groupFixture()];
    space.questions = [question("q-wait", "h1")];
    space.recentOutcomes = [
      outcome({
        board: "g1",
        board_name: "Launch",
        task: "t-group-done",
        thread: "th-group-done",
        title: "Finished in group",
      }),
      outcome({ task: "t2", title: "Second" }),
    ];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>(
        '[data-completed-task="t-group-done"]',
      );
      if (!found) throw new Error("completed group outcome missing");
      // Auxiliary reads still settling after the prefilled Chat header may
      // replace the sheet's rows; query and press the live row together.
      flush(() => fireEvent.click(within(found).getByRole("button", { name: "Open task" })));
      expect(querySheetDialog()).toBeNull();
    });
    await waitFor(() => expect(chatHeaderButton(view, "Launch")).toBeTruthy());
    expect(framesNamed("digest_ack")).toHaveLength(0);
    expect(history.state?.nehaBoardInbox).not.toBe(true);
    expect(history.state?.chat).toBe("g1");
    history.back();
    await waitFor(() => expect(querySheetDialog()).toBeNull());
  });

  it("opens a completed Page from the sheet in its Board Library without acknowledging", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q-wait", "h1")];
    space.pages = [pageOf({ id: "pg1", chat: "board1", title: "Launch Report", owner: "u1" })];
    space.recentOutcomes = [
      outcome({
        task: "t-done",
        title: "Finished",
        seq: "10",
        pages: [{ id: "pg1", title: "Launch Report" }],
      }),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    const pageBtn = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLButtonElement>('[data-outcome-page="pg1"]');
      if (!found) throw new Error("outcome page button missing");
      return found;
    });
    flush(() => fireEvent.click(pageBtn));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Launch Report" })).toBeTruthy());
    expect(framesNamed("digest_ack")).toHaveLength(0);
    expect(querySheetDialog()).toBeNull();
  });
});
