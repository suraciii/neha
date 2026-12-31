// The Space-wide waiting sheet and the Primary Bot's one digest card: a quiet
// Space shows neither, every container answers in place, and the card opens
// only on a return or an explicit question and refreshes in place.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ScreenCallbacks } from "@/pages/chat/model/screen";
import type {
  Approval,
  BoardTaskOutcome,
  BoardView,
  Chat,
  Group,
  PageView,
  QuestionView,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { pageOf, space } from "@/test/fakeSpace";
import {
  element,
  mobile,
  openChat,
  record,
  renderApp,
  rosterRow,
  useView,
  type View,
} from "@/test/view";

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
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
  screens.opened.length = 0;
  screens.claims.length = 0;
});

// Installs the desktop shell's bridge for one test and returns the File-open
// mock to assert against.
function desktopBridge() {
  const openSpaceFile = vi.fn().mockResolvedValue({ ok: true });
  (window as Window).nehaDesktop = {
    openSpaces: vi.fn(),
    getSpaceLabel: vi.fn().mockResolvedValue("This computer"),
    localComputerId: vi.fn().mockResolvedValue(null),
    hostedRoot: vi.fn().mockResolvedValue(null),
    openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
    onSpaceAttention: vi.fn(() => () => {}),
    openSpaceFile,
  } as unknown as NonNullable<Window["nehaDesktop"]>;
  return openSpaceFile;
}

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

function approval(): Approval {
  return {
    approval: "a1",
    run: "r1",
    bot: "b1",
    chat: "h1",
    action: "act1",
    step: 1,
    tool: "shell",
    summary: "printf hi > a.txt",
    reason: "rule",
    rule: null,
    decided: null,
  };
}

function boardApproval(overrides: Partial<Approval> = {}): Approval {
  return {
    ...approval(),
    approval: "a-board",
    run: "r-board",
    bot: "b2",
    chat: "board1",
    thread: "m1",
    action: "act-board",
    step: 1,
    tool: "write_file",
    summary: "write_file: notes.txt",
    reason: "rule",
    rule: "rule1",
    path_style: "posix",
    acting: "u1",
    decided: null,
    expires_at: null,
    seq: "1",
    ...overrides,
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

function must<T>(value: T | null | undefined, label: string): T {
  if (value === null || value === undefined) throw new Error(`missing ${label}`);
  return value;
}

function item(view: View, key: string): HTMLElement {
  const found = view.baseElement.querySelector<HTMLElement>(`[data-attention-item="${key}"]`);
  if (!found) throw new Error(`no attention item ${key}`);
  return found;
}

function optionIn(row: HTMLElement): HTMLButtonElement {
  return must(row.querySelector<HTMLButtonElement>(".question__option"), "question option");
}

function buttonIn(root: ParentNode, text: string): HTMLButtonElement {
  const found = [...root.querySelectorAll<HTMLButtonElement>("button")].find(
    (candidate) => candidate.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button`);
  return found;
}

function focusedItemKey(): string | null {
  return (
    document.activeElement?.closest("[data-attention-item]")?.getAttribute("data-attention-item") ??
    null
  );
}

function focusedElement(): Element {
  const active = document.activeElement;
  if (active === null) throw new Error("no focused element");
  return active;
}

function framesNamed(name: string) {
  return space.frames.filter((frame) => frame.name === name);
}

function away() {
  localStorage.setItem(LAST_ACTIVE_KEY, String(Date.now() - 16 * 60_000));
}

describe("the Space-wide waiting sheet", () => {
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

  it("covers Chat, Group, and Board requests and answers each in place", async () => {
    space.boards = [boardFixture()];
    space.groups = [groupFixture()];
    space.questions = [
      question("q-chat", "h1"),
      question("q-group", "g1"),
      { ...question("q-board", "board1"), bot: "b2" },
    ];
    space.recentOutcomes = [outcome({ task: "t1" })];
    const view = await openChat();

    // The quiet inbox names the waiting state without a number; the three
    // requests, including the Board's, stay inside the sheet.
    await waitFor(() =>
      expect(element(view, "[data-attention-inbox]").getAttribute("aria-label")).toBe(
        "Waiting on you",
      ),
    );
    expect(element(view, "[data-attention-inbox]").textContent).toBe("");
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    for (const key of ["q-chat", "q-group", "q-board"]) {
      expect(item(view, key)).toBeTruthy();
    }
    expect(view.baseElement.querySelector("[data-completed-task=t1]")).toBeTruthy();

    // Answer the Chat Question in place.
    const chatItem = item(view, "q-chat");
    flush(() => fireEvent.click(optionIn(chatItem)));
    flush(() => fireEvent.click(buttonIn(chatItem, "Send")));
    await waitFor(() => expect(framesNamed("question_decide")).toHaveLength(1));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-settled-item="q-chat"]')).toBeTruthy(),
    );

    // Arrow keys move focus from the first row to the next. The rows are
    // ordered by their request identifier, so the Board row leads here.
    const first = item(view, "q-board");
    const focusable = optionIn(first);
    focusable.focus();
    expect(document.activeElement).toBe(focusable);
    flush(() => fireEvent.keyDown(focusable, { key: "ArrowDown" }));
    expect(focusedItemKey()).toBe("q-group");
    // The other direction moves back, and the first row is the upper bound.
    flush(() => fireEvent.keyDown(focusedElement(), { key: "ArrowUp" }));
    expect(focusedItemKey()).toBe("q-board");
    flush(() => fireEvent.keyDown(focusedElement(), { key: "ArrowUp" }));
    expect(focusedItemKey()).toBe("q-board");

    // Answer the Board Question and the Group Question too.
    for (const key of ["q-board", "q-group"]) {
      const row = item(view, key);
      flush(() => fireEvent.click(optionIn(row)));
      flush(() => fireEvent.click(buttonIn(row, "Send")));
    }
    await waitFor(() => expect(framesNamed("question_decide")).toHaveLength(3));

    // The last answer settles, but the unread completed outcome keeps the
    // sheet open so it is not lost to an automatic close.
    await waitFor(
      () =>
        expect(
          view.baseElement.querySelectorAll(".board-requests-sheet__item--settled"),
        ).toHaveLength(0),
      {
        timeout: 3_000,
      },
    );
    expect(element(view, ".board-requests-sheet")).toBeTruthy();
    expect(view.baseElement.querySelector("[data-completed-task=t1]")).toBeTruthy();

    // Mark seen sends the newest outcome the sheet showed, then Close leaves.
    flush(() => fireEvent.click(buttonIn(view.baseElement, "Mark seen")));
    await waitFor(() => expect(framesNamed("digest_ack")).toHaveLength(1));
    expect(framesNamed("digest_ack")[0]?.args).toEqual({ up_to_seq: "10" });
    expect(space.digestAcks).toBe(1);
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull());
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull(),
    );
  });

  it("approves a Chat Approval and retries a failed Board Task in place", async () => {
    space.boards = [boardFixture()];
    space.approvals = [approval()];
    space.recentOutcomes = [
      outcome({ task: "t2", title: "Broken run", state: "failed", result_hint: "Network down" }),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "a1")).toBeTruthy());

    const approvalRow = item(view, "a1");
    flush(() => fireEvent.click(buttonIn(approvalRow, "Allow once")));
    await waitFor(() => expect(framesNamed("approval_decide")).toHaveLength(1));
    expect(framesNamed("approval_decide")[0]?.args).toEqual({
      approval: "a1",
      allow: true,
      lasting: false,
    });

    const failed = item(view, "task:t2:10");
    flush(() => fireEvent.click(buttonIn(failed, "Retry")));
    await waitFor(() => expect(framesNamed("task_reopen")).toHaveLength(1));
    expect(framesNamed("task_reopen")[0]?.args).toEqual({ task: "t2" });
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
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    const headings = [
      ...view.baseElement.querySelectorAll<HTMLElement>(".board-requests-sheet__board"),
    ].map((heading) => heading.textContent?.trim());
    expect(headings).toContain("Launch");
    expect(headings).not.toContain("Boards");

    // Opening the failed Group Task lands in its Group and Thread, not a Board.
    flush(() => fireEvent.click(buttonIn(item(view, "task:t-group-failed:10"), "Open task")));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".chat__name--group")?.textContent).toContain("Launch"),
    );
    await waitFor(() =>
      expect(
        space.frames.some(
          (frame) =>
            frame.name === "conversation_read" &&
            (frame.args as { thread?: string } | undefined)?.thread === "th-group-failed",
        ),
      ).toBe(true),
    );

    // A completed Group Task opens the same way from Recently finished.
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    const completed = must(
      view.baseElement.querySelector<HTMLElement>('[data-completed-task="t-group-done"]'),
      "completed group outcome",
    );
    flush(() => fireEvent.click(buttonIn(completed, "Open task")));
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

  it("offers Always allow on a solo Board approval from the sheet and sends a lasting answer", async () => {
    space.boards = [boardFixture()];
    space.approvals = [boardApproval()];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "a-board")).toBeTruthy());
    flush(() => fireEvent.click(buttonIn(item(view, "a-board"), "Always allow")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({
        approval: "a-board",
        allow: true,
        lasting: true,
      }),
    );
  });

  it("keeps a shared Board approval one-time from the sheet", async () => {
    space.boards = [
      boardFixture({
        members: [
          { member: { kind: "user", id: "u1" }, role: "manage" },
          { member: { kind: "user", id: "u2" }, role: "read" },
          { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
        ],
      }),
    ];
    space.approvals = [boardApproval({ approval: "a-shared" })];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "a-shared")).toBeTruthy());
    const row = item(view, "a-shared");
    const labels = [...row.querySelectorAll<HTMLButtonElement>("button")].map((candidate) =>
      candidate.textContent?.trim(),
    );
    expect(labels).not.toContain("Always allow");
    flush(() => fireEvent.click(buttonIn(row, "Allow once")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({
        approval: "a-shared",
        allow: true,
        lasting: false,
      }),
    );
  });

  it("lets the machine owner allow all their Bots from a shared Board sheet", async () => {
    space.boards = [
      boardFixture({
        members: [
          { member: { kind: "user", id: "u1" }, role: "manage" },
          { member: { kind: "user", id: "u2" }, role: "read" },
          { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
        ],
      }),
    ];
    space.approvals = [
      boardApproval({
        approval: "a-first",
        reason: "first_use_local",
        tool: "shell",
        summary: "printf hi",
        computer: "p1",
        lasting_scope: { local_computer: { computer: "p1" } },
      }),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "a-first")).toBeTruthy());
    await waitFor(() =>
      expect(
        [...item(view, "a-first").querySelectorAll("button")].some(
          (candidate) => candidate.textContent?.trim() === "Allow all Bots on Workstation",
        ),
      ).toBe(true),
    );
    flush(() => fireEvent.click(buttonIn(item(view, "a-first"), "Allow all Bots on Workstation")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({
        approval: "a-first",
        allow: true,
        lasting: true,
      }),
    );
  });

  it("settles Not now in place without leaving the Chat", async () => {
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
    await waitFor(() => expect(element(view, ".chat__name").textContent).toContain("Scout"));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "q2")).toBeTruthy());

    flush(() => fireEvent.click(buttonIn(item(view, "q2"), "Not now")));
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r2", request: "q2", take_control: false }]),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-settled-item="q2"]')).toBeTruthy(),
    );
    expect(element(view, ".board-requests-sheet")).toBeTruthy();
    expect(view.baseElement.textContent).toContain("Scout");
    expect(screens.opened).toEqual([]);
  });

  it("settles Local assistance in the sheet without opening the Bot's Chat", async () => {
    space.chats.push({ id: "h2", owner: "u1", bot: "b2" } as unknown as Chat);
    space.otherBot.computer = space.computer.id;
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting" };
    space.waiting.r2 = {
      reason: "control_request",
      text: "Sign in to Notes, then tell me.",
      answer: null,
      request: "q2",
    };
    space.controlRequestReply = {
      status: "declined",
      run_status: "running",
      waiting: null,
    };
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "q2")).toBeTruthy());

    await waitFor(() => expect(item(view, "q2").textContent).toContain("Needs your help"));
    expect(item(view, "q2").textContent).not.toContain("Use a remote client");
    flush(() => fireEvent.click(buttonIn(item(view, "q2"), "I've handled it, continue")));
    await waitFor(() =>
      expect(space.takeovers).toEqual([
        { run: "r2", request: "q2", take_control: true, handled: true },
      ]),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-settled-item="q2"]')).toBeTruthy(),
    );
    expect(element(view, ".chat__name").textContent).toContain("Scout");
    expect(space.chatOpens).not.toContain("b2");
    expect(screens.opened).toEqual([]);
    expect(screens.claims).toEqual([]);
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
    await waitFor(() => expect(element(view, ".chat__name").textContent).toContain("Scout"));
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "q2")).toBeTruthy());

    const take = buttonIn(item(view, "q2"), "Take control");
    await waitFor(() => expect(take.disabled).toBe(false));
    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r2", request: "q2", take_control: true }]),
    );
    await waitFor(() => expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull());
    await waitFor(() => expect(element(view, ".chat__name").textContent).toContain("Quill"));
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
    const take = buttonIn(item(view, "q2"), "Take control");
    await waitFor(() => expect(take.disabled).toBe(false));

    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".board-requests-sheet__error")?.textContent).toContain(
        "This request changed",
      ),
    );
    expect(view.baseElement.querySelector(".board-requests-sheet")).toBeTruthy();
    expect(element(view, ".chat__name").textContent).toContain("Scout");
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
    const take = buttonIn(item(view, "q2"), "Take control");
    await waitFor(() => expect(take.disabled).toBe(false));

    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".board-requests-sheet__error")?.textContent).toContain(
        "This request changed",
      ),
    );
    expect(view.baseElement.querySelector(".board-requests-sheet")).toBeTruthy();
    expect(element(view, ".chat__name").textContent).toContain("Scout");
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
    const take = buttonIn(item(view, "q2"), "Take control");
    await waitFor(() => expect(take.disabled).toBe(false));

    flush(() => fireEvent.click(take));
    await waitFor(() =>
      expect(space.takeovers).toEqual([
        { run: "r2", request: "q2", take_control: true },
        { run: "r2", request: "q2", take_control: false },
      ]),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector(".board-requests-sheet__error")?.textContent).toContain(
        "Take control is unavailable",
      ),
    );
    expect(view.baseElement.querySelector(".board-requests-sheet")).toBeTruthy();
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

    const take = buttonIn(item(view, "q2"), "Take control");
    await waitFor(() => expect(take.disabled).toBe(false));
    flush(() => fireEvent.click(take));
    await waitFor(() => expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull());
    await waitFor(() => expect(element(view, ".chat__name").textContent).toContain("Quill"));
    await waitFor(() => expect(screens.opened).toEqual(["b2"]));
    await waitFor(() => expect(screens.claims).toEqual(["b2"]));
    expect(history.state?.nehaBoardInbox).not.toBe(true);
    expect(history.state?.chat).toBe("h2");
    // The claimed screen is one phone step over the Chat; Back closes it, and
    // a second Back leaves the Chat for the roster without reopening the sheet.
    history.back();
    await waitFor(() => expect(history.state?.nehaScreen).toBeUndefined());
    expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull();
    await waitFor(() => expect(element(view, ".chat__name").textContent).toContain("Quill"));
    history.back();
    await waitFor(() => expect(history.state?.chat).toBeUndefined());
    expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull();
    expect(history.state?.nehaBoardInbox).not.toBe(true);
  });

  it("refuses a takeover wait without a request identity instead of inventing one", async () => {
    space.statuses.h1 = "waiting";
    space.activeRuns.h1 = "r3";
    space.runs.r3 = { status: "waiting" };
    space.waiting.r3 = { reason: "control_request", text: "Stale wait", answer: null };
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(item(view, "r3")).toBeTruthy());
    const before = framesNamed("attention_list").length;

    flush(() => fireEvent.click(buttonIn(item(view, "r3"), "Not now")));
    await waitFor(() => expect(framesNamed("attention_list").length).toBeGreaterThan(before));
    expect(space.takeovers).toEqual([]);
    expect(view.baseElement.querySelector('[role="alert"]')?.textContent).toContain(
      "This request changed",
    );
  });

  it("focuses the inline action first and walks into recently finished rows", async () => {
    space.boards = [boardFixture()];
    space.approvals = [boardApproval()];
    space.recentOutcomes = [outcome({ task: "t1" })];
    const scroll = vi.fn();
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scroll as unknown as typeof Element.prototype.scrollIntoView;
    try {
      const view = await openChat();
      await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
      flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
      await waitFor(() => expect(item(view, "a-board")).toBeTruthy());
      await waitFor(() => expect(document.activeElement?.textContent?.trim()).toBe("Allow once"));

      // A modified arrow is a browser shortcut, not row navigation.
      flush(() =>
        fireEvent.keyDown(document.activeElement as HTMLElement, {
          key: "ArrowDown",
          altKey: true,
        }),
      );
      expect(focusedItemKey()).toBe("a-board");

      flush(() =>
        fireEvent.keyDown(document.activeElement as HTMLElement, {
          key: "ArrowDown",
          ctrlKey: true,
        }),
      );
      expect(focusedItemKey()).toBe("a-board");

      // Down reaches the recently finished row and scrolls it into view.
      flush(() => fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowDown" }));
      expect(focusedItemKey()).toBe("completed:t1:10");
      expect(scroll).toHaveBeenCalledWith({ block: "nearest" });
    } finally {
      if (original) Element.prototype.scrollIntoView = original;
      else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
    }
  });
});

describe("Computer update attention", () => {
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
    const sheet = await waitFor(() => element<HTMLElement>(view, ".board-requests-sheet"));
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
      expect(view.baseElement.querySelector('.computers-detail[data-computer="p1"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull();
  });

  it("keeps the compact attention entry silent when a Computer only has an update available", async () => {
    space.computerUpdateNotices = [
      {
        computer_id: space.computer.id,
        name: "Workstation",
        status: "update_available",
        target_version: "2099.12.99",
      },
    ];
    const view = await openChat();
    await waitFor(() => expect(space.asked).toContain("attention_list"));
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
  });

  it("names a required Computer update on the Primary Bot digest card", async () => {
    space.computerUpdateNotices = [
      {
        computer_id: space.computer.id,
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
      },
    ];
    space.recentOutcomes = [
      outcome({ task: "t-done-1", title: "Done one", seq: "10" }),
      outcome({ task: "t-done-2", title: "Done two", seq: "11" }),
    ];
    space.digestSnapshot = {
      summary: "Two updates.",
      summary_source: "model",
      fingerprint: "fp-computer-update",
    };
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(
        view.baseElement.querySelector("[data-digest-fingerprint=fp-computer-update]"),
      ).toBeTruthy(),
    );
    const card = element(view, ".digest-card");
    expect(card.textContent).toContain("1 computer needs an update");
    expect(card.textContent).not.toContain("2099.12.99");
    const row = card.querySelector<HTMLButtonElement>('[data-digest-group="computers"]');
    if (!row) throw new Error("no digest computer update row");
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
  });
});

describe("the Primary Bot digest card", () => {
  beforeEach(() => {
    localStorage.removeItem(LAST_ACTIVE_KEY);
  });

  it("opens one card on return with a backlog and stays quiet on a normal visit", async () => {
    space.recentOutcomes = [outcome({ task: "t1" }), outcome({ task: "t2", title: "Second" })];
    space.digestSnapshot = {
      summary: "Two tasks finished while you were away.",
      summary_source: "model",
      fingerprint: "fp-1",
    };
    away();
    const view = await openChat();
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeTruthy());
    const cards = view.baseElement.querySelectorAll("[data-digest-card]");
    expect(cards).toHaveLength(1);
    expect(cards[0]?.textContent).toContain("Two tasks finished while you were away.");
    expect(cards[0]?.textContent).toContain("2 completed");
    expect(framesNamed("digest_snapshot")).toHaveLength(1);
    expect(framesNamed("digest_snapshot")[0]?.args).toEqual({ locale: "en-US" });
    // With nothing actionable, the quiet inbox stays out of the roster; the
    // card is where the recent completions remain reachable.
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
    // The card is not a Chat Message; the stream stays empty.
    expect(view.baseElement.querySelectorAll(".chat__stream .chat-row")).toHaveLength(0);

    // Folding keeps the same card and the same backlog.
    const fold = must(
      view.baseElement.querySelector<HTMLButtonElement>(".digest-card__fold"),
      "digest fold button",
    );
    flush(() => fireEvent.click(fold));
    expect(view.baseElement.querySelector(".digest-card__body")).toBeTruthy();
    expect(view.baseElement.querySelector<HTMLElement>(".digest-card__body")?.hidden).toBe(true);
    expect(view.baseElement.querySelector(".digest-card__count")?.textContent).toBe("2 completed");
    expect(framesNamed("digest_ack")).toHaveLength(0);

    // Dismissing removes the card and marks the backlog seen.
    flush(() =>
      fireEvent.click(
        must(
          view.baseElement.querySelector<HTMLButtonElement>(".digest-card__dismiss"),
          "digest dismiss",
        ),
      ),
    );
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
    expect(framesNamed("digest_ack")).toHaveLength(1);
    expect(framesNamed("digest_ack")[0]?.args).toEqual({ up_to_seq: "10" });
  });

  it("stays silent in real time at one item and on an ordinary visit", async () => {
    space.recentOutcomes = [outcome({ task: "t1" })];
    const view = await openChat();
    await waitFor(() => expect(space.asked).toContain("attention_list"));
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(framesNamed("digest_snapshot")).toHaveLength(0);

    // An ordinary instruction that asks to summarize a file is not a progress
    // question, so it reads no digest.
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), {
        target: { value: "summarize this file" },
      }),
    );
    fireEvent.submit(element(view, "form.composer"));
    await waitFor(() => expect(framesNamed("message_send")).toHaveLength(1));
    expect(framesNamed("digest_snapshot")).toHaveLength(0);

    // A code-shaped instruction that merely names a status or a report is not
    // a progress question either.
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), {
        target: { value: "Fix HTTP status 500" },
      }),
    );
    fireEvent.submit(element(view, "form.composer"));
    await waitFor(() => expect(framesNamed("message_send")).toHaveLength(2));
    expect(framesNamed("digest_snapshot")).toHaveLength(0);

    // An explicit progress question asks the Space, which still answers no
    // summary below two items, so no card appears.
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), {
        target: { value: "show me progress" },
      }),
    );
    fireEvent.submit(element(view, "form.composer"));
    await waitFor(() => expect(framesNamed("digest_snapshot")).toHaveLength(1));
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(framesNamed("message_send")).toHaveLength(3);
  });

  it("opens on a progress question and refreshes the same card in place", async () => {
    space.recentOutcomes = [outcome({ task: "t1" }), outcome({ task: "t2", title: "Second" })];
    space.digestSnapshot = {
      summary: "Two tasks finished.",
      summary_source: "model",
      fingerprint: "fp-1",
    };
    const view = await openChat();
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), {
        target: { value: "show me progress" },
      }),
    );
    fireEvent.submit(element(view, "form.composer"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-digest-fingerprint=fp-1]")).toBeTruthy(),
    );
    expect(view.baseElement.querySelectorAll("[data-digest-card]")).toHaveLength(1);

    // A new outcome arrives while the card is on screen: the one card refreshes
    // in place instead of stacking another.
    space.recentOutcomes = [
      outcome({ task: "t1" }),
      outcome({ task: "t2", title: "Second" }),
      outcome({ task: "t3", title: "Third" }),
    ];
    space.digestSnapshot = {
      summary: "Three tasks finished.",
      summary_source: "model",
      fingerprint: "fp-2",
    };
    record("neha.task.state_changed", { task: "t3", state: "completed" });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-digest-fingerprint=fp-2]")).toBeTruthy(),
    );
    const cards = view.baseElement.querySelectorAll("[data-digest-card]");
    expect(cards).toHaveLength(1);
    expect(cards[0]?.textContent).toContain("Three tasks finished.");
    expect(view.baseElement.querySelector("[data-digest-fingerprint=fp-1]")).toBeNull();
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

    const file = view.baseElement.querySelector<HTMLAnchorElement>("[data-digest-file=f1]");
    expect(file?.getAttribute("href")).toBe("/api/files/f1");
    expect(file?.getAttribute("download")).toBe("report.txt");
    expect(file?.getAttribute("target")).toBeNull();
    expect(file?.textContent).toContain("report.txt");

    flush(() => fireEvent.click(element(view, "[data-digest-page=pg1]")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeTruthy());

    // Opening the unified sheet from the card, then closing it, marks the
    // backlog seen and leaves no card or inbox behind.
    flush(() => fireEvent.click(element(view, "[data-digest-open]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull());
    expect(framesNamed("digest_ack")).toHaveLength(1);
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
  });

  it("opens a digest File through the desktop bridge without leaving the page", async () => {
    const openSpaceFile = desktopBridge();
    space.pages = [];
    space.recentOutcomes = [
      outcome({
        task: "t1",
        files: [{ id: "f1", name: "report.txt" }],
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
    const entry = must(
      view.baseElement.querySelector<HTMLButtonElement>("[data-digest-file=f1]"),
      "desktop file entry",
    );
    expect(entry.tagName).toBe("BUTTON");
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(openSpaceFile).toHaveBeenCalledWith("f1", "report.txt"));
    await waitFor(() => expect(entry.disabled).toBe(false));

    // A refused open leaves a quiet notice instead of a browser tab.
    openSpaceFile.mockResolvedValueOnce({ ok: false, error: "The file could not be opened." });
    flush(() => fireEvent.click(entry));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".digest-card__notice")?.textContent).toContain(
        "The file could not be opened.",
      ),
    );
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
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-digest-open]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    expect(history.state?.nehaBoardInbox).toBe(true);

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull());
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
    // A waiting request keeps the quiet inbox available; the completed Group
    // outcome stays reachable inside the same sheet.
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
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-completed-task=t-group-done]")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        buttonIn(
          must(
            view.baseElement.querySelector<HTMLElement>("[data-completed-task=t-group-done]"),
            "completed group outcome",
          ),
          "Open task",
        ),
      ),
    );
    await waitFor(() => expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull());
    await waitFor(() =>
      expect(view.baseElement.querySelector(".chat__name--group")?.textContent).toContain("Launch"),
    );
    expect(framesNamed("digest_ack")).toHaveLength(0);
    expect(history.state?.nehaBoardInbox).not.toBe(true);
    expect(history.state?.chat).toBe("g1");
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull());
  });

  it("refreshes the one card when the composition changes at the same backlog count", async () => {
    space.recentOutcomes = [
      outcome({ task: "t1", seq: "10" }),
      outcome({ task: "t2", seq: "20", title: "Second" }),
    ];
    space.digestSnapshot = {
      summary: "Two tasks finished.",
      summary_source: "model",
      fingerprint: "fp-1",
    };
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-digest-fingerprint=fp-1]")).toBeTruthy(),
    );
    expect(framesNamed("digest_snapshot")).toHaveLength(1);

    // Still two outcomes, but the set changed: t1 was replaced by t3.
    space.recentOutcomes = [
      outcome({ task: "t2", seq: "20", title: "Second" }),
      outcome({ task: "t3", seq: "30", title: "Third" }),
    ];
    space.digestSnapshot = {
      summary: "Two tasks remain.",
      summary_source: "model",
      fingerprint: "fp-2",
    };
    record("neha.task.state_changed", { task: "t3", state: "completed" });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-digest-fingerprint=fp-2]")).toBeTruthy(),
    );
    expect(framesNamed("digest_snapshot")).toHaveLength(2);
  });

  it("uses the Chinese digest copy and sends the Chinese locale", async () => {
    space.recentOutcomes = [outcome({ task: "t1" }), outcome({ task: "t2", title: "Second" })];
    space.digestSnapshot = {
      summary: "两项任务已完成。",
      summary_source: "model",
      fingerprint: "fp-zh",
    };
    flush(() => setLocale("zh-CN"));
    away();
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-digest-card]")).toBeTruthy());
    expect(element(view, "[data-digest-card]").textContent).toContain("2 项已完成");
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
    expect(framesNamed("digest_snapshot")[0]?.args).toEqual({ locale: "zh-CN" });
  });

  it("names waiting requests and their batch on the card when something waits", async () => {
    space.statuses.h1 = "waiting";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = { status: "waiting" };
    space.waiting.r1 = {
      reason: "control_request",
      text: "Sign in to the bank.",
      answer: null,
      request: "q1",
    };
    space.recentOutcomes = [outcome({ task: "t1" })];
    space.digestSnapshot = {
      waiting: 1,
      unread_outcomes: 1,
      backlog: 2,
      summary: "One request waits and one task finished.",
      summary_source: "model",
      fingerprint: "fp-wait",
    };
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-digest-fingerprint=fp-wait]")).toBeTruthy(),
    );
    expect(element(view, "[data-digest-card]").textContent).toContain("1 waiting for you");
    expect(element(view, "[data-attention-inbox]").getAttribute("aria-label")).toBe(
      "Waiting on you",
    );
    // The digest card's own button opens the same waiting sheet.
    flush(() => fireEvent.click(element(view, "[data-digest-open]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
  });
});

describe("the shared waiting and progress counts", () => {
  beforeEach(() => {
    localStorage.removeItem(LAST_ACTIVE_KEY);
  });

  it("shows one set of real counts in the roster, sheet, and digest", async () => {
    flush(() => setLocale("zh-CN"));
    space.boards = [boardFixture()];
    space.questions = [question("q-wait", "h1")];
    space.approvals = [approval()];
    space.recentOutcomes = [
      outcome({
        task: "t-done-1",
        title: "Three files",
        seq: "10",
        files: [
          { id: "f1", name: "one.pdf" },
          { id: "f2", name: "two.pdf" },
          { id: "f3", name: "three.pdf" },
        ],
        pages: [{ id: "pg1", title: "Plan" }],
      }),
      outcome({ task: "t-done-2", title: "Second", seq: "11" }),
      outcome({
        task: "t-fail",
        title: "Transcribe",
        seq: "12",
        state: "failed",
        result_hint: "连接中断",
      }),
    ];
    space.digestSnapshot = {
      summary: "两项等你回应，一项可重试，两项已完成。",
      summary_source: "model",
      fingerprint: "fp-w1",
    };
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-digest-fingerprint=fp-w1]")).toBeTruthy(),
    );

    const inbox = element(view, "[data-attention-inbox]");
    expect(inbox.getAttribute("aria-label")).toBe("等你回应");
    expect(inbox.textContent).toBe("");

    const card = element(view, "[data-digest-card]");
    expect(card.textContent).toContain("2 件等你回应");
    expect(card.textContent).toContain("1 项可重试");
    expect(card.textContent).toContain("2 项已完成");
    expect(card.textContent).toContain("three.pdf");
    expect(
      [...card.querySelectorAll("[data-digest-group]")].map((node) =>
        node.getAttribute("data-digest-group"),
      ),
    ).toEqual(["waiting", "retryable", "done"]);
    flush(() => fireEvent.click(element(view, ".digest-card__fold")));
    expect(element(view, ".digest-card__count").textContent).toBe("2 件等你回应");
    expect(element(view, ".digest-card__count").textContent).not.toContain("5");

    flush(() => fireEvent.click(inbox));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    const sheet = element(view, ".board-requests-sheet");
    expect(sheet.querySelector(".board-requests-sheet__bucket--waiting")?.textContent).toContain(
      "2",
    );
    expect(sheet.querySelector(".board-requests-sheet__bucket--retry")?.textContent).toContain("1");
    expect(sheet.querySelector(".board-requests-sheet__bucket--done")?.textContent).toContain("2");
    expect(sheet.querySelectorAll("[data-completed-task]")).toHaveLength(2);
    expect(sheet.querySelector('[data-completed-task="t-done-1"]')?.textContent).toContain(
      "one.pdf",
    );
    // A mixed failed and completed batch uses the one watermark only through
    // closing the sheet, never a group-level Mark seen.
    expect(sheet.querySelector("[data-mark-seen]")).toBeNull();
    expect(framesNamed("digest_snapshot")).toHaveLength(1);
  });

  it("never presents a failed Task's Files as completed deliverables", async () => {
    space.boards = [boardFixture()];
    space.recentOutcomes = [
      outcome({ task: "t-done", title: "Finished", seq: "10" }),
      outcome({
        task: "t-fail",
        title: "Failed",
        state: "failed",
        seq: "11",
        files: [{ id: "failed-file", name: "not-delivered.pdf" }],
      }),
    ];
    space.digestSnapshot = {
      summary: "One finished and one failed.",
      summary_source: "model",
      fingerprint: "fp-failed-files",
    };
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(
        view.baseElement.querySelector("[data-digest-fingerprint=fp-failed-files]"),
      ).toBeTruthy(),
    );
    const card = element(view, "[data-digest-card]");
    expect(card.textContent).toContain("1 completed");
    expect(card.textContent).toContain("1 to retry");
    expect(card.textContent).not.toContain("not-delivered.pdf");
    expect(view.baseElement.querySelector("[data-digest-file=failed-file]")).toBeNull();
    // The digest's only direct materials come from completed Tasks.
    expect(view.baseElement.querySelector("[data-digest-file]")).toBeNull();
  });

  it("opens a completed Page from the sheet in its Board Library without acknowledging", async () => {
    space.boards = [boardFixture()];
    // A waiting request opens the sheet, where the completed Page remains.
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
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-outcome-page=pg1]")).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, "[data-outcome-page=pg1]")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeTruthy());
    expect(framesNamed("digest_ack")).toHaveLength(0);
    expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull();
  });

  it("names retryable work without requests and shows only real group copy", async () => {
    space.boards = [boardFixture()];
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Retry me", state: "failed", result_hint: "Lost link" }),
    ];
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, "[data-attention-inbox]").getAttribute("aria-label")).toBe("Can retry"),
    );
    expect(element(view, "[data-attention-inbox]").textContent).toBe("");
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    expect(element(view, ".board-requests-sheet").textContent).toContain("Retry me");
    expect(
      element(view, ".board-requests-sheet").querySelector(
        ".board-requests-sheet__bucket--waiting",
      ),
    ).toBeNull();
  });

  it("keeps completed deliverables after the last question is answered and sends no chat message", async () => {
    space.boards = [boardFixture()];
    space.questions = [question("q-wait", "h1")];
    space.recentOutcomes = [
      outcome({
        task: "t-kept",
        title: "Finished deck",
        files: [{ id: "f1", name: "deck.pdf" }],
      }),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    const row = await waitFor(() => item(view, "q-wait"));
    const messagesBefore = framesNamed("message_send").length;
    flush(() => fireEvent.click(optionIn(row)));
    flush(() => fireEvent.click(buttonIn(row, "Send")));
    await waitFor(() => expect(framesNamed("question_decide")).toHaveLength(1));
    expect(framesNamed("message_send")).toHaveLength(messagesBefore);
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-settled-item="q-wait"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector('[data-completed-task="t-kept"]')).toBeTruthy();
    expect(view.baseElement.querySelector(".board-requests-sheet")).toBeTruthy();
  });

  it("recomputes retry eligibility when authority is revoked while the sheet is open", async () => {
    space.boards = [boardFixture()];
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Transcribe", state: "failed", result_hint: "Lost link" }),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-retry-task=t-fail]")).toBeTruthy(),
    );

    space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
      }),
    ];
    record("neha.board.grant_revoked", {
      board: "board1",
      principal: { kind: "user", id: "u1" },
    });
    await waitFor(() => {
      expect(view.baseElement.querySelector("[data-retry-task=t-fail]")).toBeNull();
      expect(
        view.baseElement.querySelector(".board-requests-sheet__bucket--progress")?.textContent,
      ).toContain("Transcribe");
    });
    expect(view.baseElement.querySelector(".board-requests-sheet__bucket--retry")).toBeNull();
    expect(view.baseElement.querySelector(".board-requests-sheet__bucket--done")).toBeNull();
  });

  it("marks only the shown batch on close and leaves a later unread result", async () => {
    space.boards = [boardFixture()];
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Failed", state: "failed", seq: "9" }),
      outcome({ task: "t-done", title: "Shown", seq: "10" }),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    expect(view.baseElement.querySelector("[data-mark-seen]")).toBeNull();

    // A newer result arrives after the sheet was opened. The close marks only
    // the shown batch through the single highest shown cursor.
    space.recentOutcomes = [
      outcome({ task: "t-fail", title: "Failed", state: "failed", seq: "9" }),
      outcome({ task: "t-done", title: "Shown", seq: "10" }),
      outcome({ task: "t-later", title: "Later", seq: "11" }),
    ];
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(framesNamed("digest_ack")).toHaveLength(1));
    expect(framesNamed("digest_ack")[0]?.args).toEqual({ up_to_seq: "10" });
    expect(space.recentOutcomes.map((row) => row.seq)).toEqual(["11"]);
  });

  it("uses the singular progress label for one read-only failure", async () => {
    space.boards = [boardFixture({ archived: true })];
    space.recentOutcomes = [
      outcome({ task: "t-done", title: "Done", seq: "10" }),
      outcome({
        task: "t-progress-1",
        title: "Stuck",
        state: "failed",
        seq: "11",
        result_hint: "Lost link",
      }),
    ];
    space.digestSnapshot = {
      summary: "One progress update.",
      summary_source: "model",
      fingerprint: "fp-progress-1",
    };
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(
        view.baseElement.querySelector("[data-digest-fingerprint=fp-progress-1]"),
      ).toBeTruthy(),
    );
    expect(
      element(view, ".digest-card__group-row--progress .digest-card__group-title").textContent,
    ).toBe("1 progress update");
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
  });

  it("uses the plural progress label and keeps both Chinese forms correct", async () => {
    space.boards = [boardFixture({ archived: true })];
    space.recentOutcomes = [
      outcome({ task: "t-done", title: "Done", seq: "10" }),
      outcome({ task: "t-progress-1", title: "Stuck one", state: "failed", seq: "11" }),
      outcome({ task: "t-progress-2", title: "Stuck two", state: "failed", seq: "12" }),
    ];
    space.digestSnapshot = {
      summary: "Two progress updates.",
      summary_source: "model",
      fingerprint: "fp-progress-2",
    };
    away();
    const view = await openChat();
    await waitFor(() =>
      expect(
        view.baseElement.querySelector("[data-digest-fingerprint=fp-progress-2]"),
      ).toBeTruthy(),
    );
    expect(
      element(view, ".digest-card__group-row--progress .digest-card__group-title").textContent,
    ).toBe("2 progress updates");
    expect(view.baseElement.querySelector("[data-attention-inbox]")).toBeNull();
    expect(t("attention.count.progress.one", { count: 1 }, "zh-CN")).toBe("1 项进展");
    expect(t("attention.count.progress.other", { count: 2 }, "zh-CN")).toBe("2 项进展");
  });
});
