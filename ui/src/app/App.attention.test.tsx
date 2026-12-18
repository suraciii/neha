// The Space-wide waiting sheet and the Primary Bot's one digest card: a quiet
// Space shows neither, every container answers in place, and the card opens
// only on a return or an explicit question and refreshes in place.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Approval,
  BoardTaskOutcome,
  BoardView,
  Group,
  PageView,
  QuestionView,
} from "@/shared/api";
import { pageOf, space } from "@/test/fakeSpace";
import { element, openChat, record, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

const LAST_ACTIVE_KEY = "neha.attention.lastActive.v1";

afterEach(() => {
  localStorage.removeItem(LAST_ACTIVE_KEY);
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
    expect(view.baseElement.querySelector(".roster__board-requests")).toBeNull();
    expect(view.baseElement.querySelector("[data-attention-bar]")).toBeNull();
    expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull();
    expect(framesNamed("digest_snapshot")).toHaveLength(0);
  });

  it("covers Chat, Group, and Board requests and answers each in place", async () => {
    space.boards = [boardFixture()];
    space.groups = [groupFixture()];
    space.questions = [
      question("q-chat", "h1"),
      question("q-group", "g1"),
      question("q-board", "board1"),
    ];
    space.recentOutcomes = [outcome({ task: "t1" })];
    const view = await openChat();

    // The compact bar counts every waiting request and every unread outcome.
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-attention-bar]")?.textContent).toContain("4"),
    );
    flush(() => fireEvent.click(element(view, "[data-attention-bar]")));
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

    // The last answer settles, then the sheet closes itself and marks the
    // backlog seen.
    await waitFor(
      () => expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull(),
      {
        timeout: 3_000,
      },
    );
    expect(space.digestAcks).toBeGreaterThanOrEqual(1);
    await waitFor(() => expect(view.baseElement.querySelector("[data-attention-bar]")).toBeNull());
  });

  it("approves a Chat Approval and retries a failed Board Task in place", async () => {
    space.boards = [boardFixture()];
    space.approvals = [approval()];
    space.recentOutcomes = [
      outcome({ task: "t2", title: "Broken run", state: "failed", result_hint: "Network down" }),
    ];
    const view = await openChat();
    await waitFor(() => expect(element(view, "[data-attention-bar]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-bar]")));
    await waitFor(() => expect(item(view, "a1")).toBeTruthy());

    const approvalRow = item(view, "a1");
    flush(() => fireEvent.click(buttonIn(approvalRow, "Allow once")));
    await waitFor(() => expect(framesNamed("approval_decide")).toHaveLength(1));
    expect(framesNamed("approval_decide")[0]?.args).toEqual({
      approval: "a1",
      allow: true,
      lasting: false,
    });

    const failed = item(view, "task:t2");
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
    await waitFor(() => expect(element(view, "[data-attention-bar]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-bar]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    const headings = [
      ...view.baseElement.querySelectorAll<HTMLElement>(".board-requests-sheet__board"),
    ].map((heading) => heading.textContent?.trim());
    expect(headings).toContain("Launch");
    expect(headings).not.toContain("Boards");

    // Opening the failed Group Task lands in its Group and Thread, not a Board.
    flush(() => fireEvent.click(buttonIn(item(view, "task:t-group-failed"), "Open task")));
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
    await waitFor(() => expect(element(view, "[data-attention-bar]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-bar]")));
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
    await waitFor(() => expect(element(view, "[data-attention-bar]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-bar]")));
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
    await waitFor(() => expect(element(view, "[data-attention-bar]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-bar]")));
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
    await waitFor(() => expect(element(view, "[data-attention-bar]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-bar]")));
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
    expect(cards[0]?.textContent).toContain("Handle 2 items");
    expect(framesNamed("digest_snapshot")).toHaveLength(1);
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
    await waitFor(() => expect(view.baseElement.querySelector("[data-attention-bar]")).toBeNull(), {
      timeout: 3_000,
    });
  });

  it("stays silent in real time at one item and on an ordinary visit", async () => {
    space.recentOutcomes = [outcome({ task: "t1" })];
    const view = await openChat();
    await waitFor(() => expect(space.asked).toContain("attention_list"));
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
    expect(framesNamed("message_send")).toHaveLength(2);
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
    expect(file?.textContent).toContain("report.txt");

    flush(() => fireEvent.click(element(view, "[data-digest-page=pg1]")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeTruthy());

    // Opening the unified sheet from the card, then closing it, marks the
    // backlog seen and leaves no card or bar behind.
    flush(() => fireEvent.click(element(view, "[data-digest-open]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".board-requests-sheet")).toBeNull());
    expect(framesNamed("digest_ack")).toHaveLength(1);
    await waitFor(() => expect(view.baseElement.querySelector("[data-digest-card]")).toBeNull());
  });
});
