import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Group, Message, QuestionView } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { drain, element, openChat, record, renderApp, rosterRow, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const question: QuestionView = {
  question: "q1",
  answer: null,
  message: "mq",
  run: "rq",
  chat: "h1",
  bot: "b1",
  acting: "u1",
  step: 1,
  index: 0,
  call: "cq",
  input: { text: "Which environment?", options: ["Staging", "Production"] },
  decision: null,
  expired: false,
  expires_at: null,
  closed: false,
  seq: "1",
};

function ask() {
  space.questions.push({ ...question });
  space.messages.push({
    id: "mq",
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "Which environment?",
    at: "2026-01-01T00:00:00.000Z",
    seq: "sm",
    run: "rq",
    file: null,
    card: { kind: "question", input: question.input, question: question.question },
  } as Message);
  space.runs.rq = { status: "waiting" };
  space.statuses.h1 = "waiting";
  space.activeRuns.h1 = "rq";
}

useView();

afterEach(() => {
  document.title = "";
});

describe("App with Questions", () => {
  it("restores a historical Question's expiry when the Chat first opens", async () => {
    ask();
    space.questions = space.questions.map((known) => ({ ...known, expired: true }));
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, ".question").textContent).toContain("Question expired"),
    );
    expect(view.container.querySelector(".question form")).toBeNull();
    expect(space.asked).toContain("question_list");
  });

  it("uses the Space's closed state for a Question whose Run already stopped", async () => {
    ask();
    space.questions = space.questions.map((known) => ({ ...known, closed: true }));
    space.runs.rq = { status: "cancelled" };
    space.statuses.h1 = "idle";
    space.activeRuns.h1 = null;
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, ".question").textContent).toContain("Question closed"),
    );
    expect(view.container.querySelector(".question form")).toBeNull();
  });

  it("keeps a decision that arrives before a delayed pending Question list", async () => {
    ask();
    space.holdQuestions();
    const view = renderApp();
    await waitFor(() => expect(space.handlers).not.toBeNull());
    await waitFor(() => expect(space.asked).toContain("question_list"));
    record("neha.question.decided", {
      question: "q1",
      run: "rq",
      user: "u1",
      decision: { kind: "skipped" },
    });
    space.releaseQuestions();
    await waitFor(() => expect(element(view, ".question").textContent).toContain("Skipped"));
    expect(view.container.querySelector(".question form")).toBeNull();
  });

  it("does not leak one Conversation's Question into another Conversation's wait", async () => {
    ask();
    space.chats = [space.chat, space.otherChat];
    space.statuses.h2 = "waiting";
    space.activeRuns.h2 = "r2";
    space.runs.r2 = { status: "waiting", approval: "a2" };
    space.approvals.push({
      approval: "a2",
      run: "r2",
      bot: "b2",
      chat: "h2",
      action: "act2",
      step: 1,
      tool: "shell",
      summary: "printf hi",
      reason: "first_use_local",
      rule: null,
    });
    const view = await openChat();
    expect(element(view, ".composer__pending").textContent).toContain("answers");
    const rows = view.container.querySelectorAll<HTMLButtonElement>(".roster__row");
    const second = rows[1];
    if (!second) throw new Error("no second Chat");
    fireEvent.click(second);
    await waitFor(() => expect(element(view, '[data-approval="a2"]')).toBeTruthy());
    expect(element(view, ".chat__head").textContent).not.toContain("Bot has a question");
    expect(element(view, ".composer__pending").textContent).not.toContain("answers");
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      configurable: true,
      value: vi.fn(),
    });
    try {
      fireEvent.click(element<HTMLButtonElement>(view, ".chat__attention"));
      await waitFor(() => expect(document.activeElement?.getAttribute("data-approval")).toBe("a2"));
    } finally {
      delete (Element.prototype as Partial<Element>).scrollIntoView;
    }
  });

  it("focuses the Question Card named by a notification link", async () => {
    ask();
    history.replaceState(null, "", "/?chat=h1&question=q1");
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      configurable: true,
      value: vi.fn(),
    });
    const view = renderApp();
    await waitFor(() => expect(document.activeElement?.getAttribute("data-question")).toBe("q1"));
    expect(view.container.querySelector(".question form")).not.toBeNull();
    delete (Element.prototype as Partial<Element>).scrollIntoView;
  });

  it("refreshes Group Question outcomes when the Group state changes", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" } },
        { member: { kind: "bot", id: "b1" }, added_by: "u1" },
      ],
      status: "idle",
      active_runs: [],
    };
    space.groups = [group];
    space.extraBots = [space.otherBot];
    space.questions = [{ ...question, chat: "g1", seq: "1" }];
    space.groupMessages = [
      {
        id: "mq",
        chat: "g1",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        text: "Which environment?",
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: "rq",
        file: null,
        card: { kind: "question", input: question.input, question: "q1" },
      } as Message,
    ];
    const view = await openChat();
    fireEvent.click(rosterRow(view, "Launch"));
    await waitFor(() => expect(element(view, ".question form")).not.toBeNull());
    space.questions = space.questions.map((known) => ({
      ...known,
      decision: { kind: "skipped" },
    }));
    record("neha.group.state_changed", { group: "g1", status: "working" });
    await waitFor(() => expect(element(view, ".question").textContent).toContain("Skipped"));
  });

  it("projects requested and decided events into the Message's Card", async () => {
    ask();
    const view = await openChat();
    record("neha.message.added", {
      message: "mq",
      chat: "h1",
      text: "Which environment?",
      run: "rq",
      card: { kind: "question", input: question.input, question: "q1" },
    });
    record("neha.question.requested", { ...question });
    await waitFor(() =>
      expect(element(view, ".question h2").textContent).toBe("Which environment?"),
    );
    expect(element(view, ".question h2").textContent).toBe("Which environment?");
    expect(element(view, ".chat__head").textContent).toContain("Bot has a question");

    record("neha.question.decided", {
      question: "q1",
      run: "rq",
      user: "u1",
      decision: { kind: "answered", text: "Production", option: 1 },
    });
    await waitFor(() => expect(element(view, ".question").textContent).toContain("Production"));
    expect(view.container.querySelector(".question form")).toBeNull();
  });

  it("projects a Question's expiry event without an earlier decision", async () => {
    ask();
    const view = await openChat();
    record("neha.question.expired", { question: "q1", run: "rq" });
    await waitFor(() =>
      expect(element(view, ".question").textContent).toContain("Question expired"),
    );
    expect(view.container.querySelector(".question form")).toBeNull();
  });

  it("sends a Question decision through the command channel", async () => {
    ask();
    const view = await openChat();
    record("neha.message.added", {
      message: "mq",
      chat: "h1",
      text: "Which environment?",
      run: "rq",
      card: { kind: "question", input: question.input, question: "q1" },
    });
    record("neha.question.requested", { ...question });
    await waitFor(() => expect(view.container.querySelector(".question form")).not.toBeNull());
    fireEvent.click(view.getByRole("button", { name: "Skip" }));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({ question: "q1", decision: { kind: "skipped" } });
    await waitFor(() => expect(element(view, ".question").textContent).toContain("Skipped"));
  });

  it("answers a waiting Question from the composer and keeps its Card answerable", async () => {
    ask();
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector(".question")).toBeTruthy());

    const send = element<HTMLButtonElement>(view, ".composer__send");
    const input = element<HTMLTextAreaElement>(view, "textarea");
    // The reader may answer the Question by typing: the composer names that
    // act, and the Card keeps its own options and skip.
    expect(send.textContent).toBe("Answer");
    expect(send.getAttribute("aria-label")).toBe("Answer");
    expect(input.placeholder).toBe("Answer Scout…");
    expect(element(view, ".composer__pending").textContent).toContain("answers");
    expect(view.getByRole("button", { name: "Skip" })).toBeTruthy();
    // A one-to-one Chat decides a plain choice from the row: no Send waits
    // beside it, though the typed composer answer above still works.
    expect(
      view.container.querySelector(".question .question__form button[type='submit']"),
    ).toBeNull();

    flush(() => fireEvent.input(input, { target: { value: "Staging" } }));
    fireEvent.submit(element(view, "form.composer"));
    await waitFor(() => expect(space.sent).toContainEqual({ chat: "h1", text: "Staging" }));

    // The typed answer went through the Message route, not a Card decision,
    // and the Card's own controls are still there.
    expect(space.questionDecisions).toEqual([]);
    expect(view.container.querySelector(".question")).toBeTruthy();
    expect(view.getByRole("button", { name: "Skip" })).toBeTruthy();
  });

  it("decides a one-to-one Question from the row press", async () => {
    ask();
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector(".question")).toBeTruthy());

    // The 1:1 Card decides on the row press, with the decision the Send path
    // would have sent, and the record then answers the Card.
    fireEvent.click(view.getByRole("button", { name: "Staging" }));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({
      question: "q1",
      decision: { kind: "answered", text: "Staging", option: 0 },
    });
    await waitFor(() => expect(element(view, ".question").textContent).toContain("Staging"));
    expect(view.container.querySelector(".question form")).toBeNull();
  });

  it("keeps a Group Question's Send on a row press", async () => {
    // A Group stream keeps the two-step answer: the same row press only picks
    // it, because answering a Group speaks to every member.
    space.groups = [
      {
        id: "g1",
        owner: "u1",
        name: "Launch",
        created: "2026-01-01T00:00:00.000Z",
        members: [
          { member: { kind: "user", id: "u1" } },
          { member: { kind: "bot", id: "b1" }, added_by: "u1" },
        ],
        status: "idle",
        active_runs: [],
      },
    ];
    space.questions = [{ ...question, chat: "g1", seq: "1" }];
    space.groupMessages = [
      {
        id: "mq",
        chat: "g1",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        text: "Which environment?",
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: "rq",
        file: null,
        card: { kind: "question", input: question.input, question: "q1" },
      } as Message,
    ];
    const view = await openChat();
    fireEvent.click(rosterRow(view, "Launch"));
    await waitFor(() => expect(element(view, ".question form")).not.toBeNull());

    const option = view.container.querySelector<HTMLButtonElement>(".question__option");
    if (!option) throw new Error("no Group Question option");
    flush(() => fireEvent.click(option));
    expect(option.getAttribute("aria-pressed")).toBe("true");
    expect(space.questionDecisions).toEqual([]);
    const send = view.container.querySelector<HTMLButtonElement>(
      ".question .question__form button[type='submit']",
    );
    if (!send) throw new Error("no Group Question Send");
    flush(() => fireEvent.click(send));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({
      question: "q1",
      decision: { kind: "answered", text: "Staging", option: 0 },
    });
  });

  it("waits for the expired event when a Question response races expiry", async () => {
    ask();
    space.expiredCommands.push("question_decide");
    const view = await openChat();
    fireEvent.click(view.getByRole("button", { name: "Skip" }));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    await drain();
    expect(element(view, ".question").textContent).not.toContain("Skipped");
    expect(view.container.querySelector(".chat__stop")).not.toBeNull();
    record("neha.question.expired", { question: "q1", run: "rq" });
    await waitFor(() =>
      expect(element(view, ".question").textContent).toContain("Question expired"),
    );
  });

  it("counts a Group Question in the roster, Group row, and title", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" } },
        { member: { kind: "bot", id: "b1" }, added_by: "u1" },
      ],
      status: "waiting",
      active_runs: [{ run: "rq", bot: "b1", status: "waiting" }],
    };
    space.groups = [group];
    space.questions = [{ ...question, chat: "g1" }];
    const view = renderApp();
    const botState = () =>
      rosterRow(view, "Scout").querySelector(".roster__state")?.textContent ?? "";

    // The one attention list names the Bot and the Group, so the title, the
    // Bot's roster row, and the Group's row all say the same thing.
    await waitFor(() => expect(document.title).toBe("(1) localhost — Neha"));
    await waitFor(() => expect(botState()).toBe("Waiting on you: Bot has a question"));
    const groupState = () =>
      view.container.querySelector(".roster__row--group .roster__state")?.textContent ?? "";
    await waitFor(() => expect(groupState()).toBe("Waiting for you"));

    // Answering it clears every one of those marks.
    space.questions = space.questions.map((known) => ({
      ...known,
      decision: { kind: "answered", text: "Staging" },
    }));
    space.groups = [
      { ...group, status: "working", active_runs: [{ run: "rq", bot: "b1", status: "running" }] },
    ];
    record("neha.question.decided", {
      question: "q1",
      run: "rq",
      decision: { kind: "answered", text: "Staging" },
    });
    record("neha.group.state_changed", { group: "g1", status: "working" });
    await waitFor(() => expect(document.title).toBe("localhost — Neha"));
    await waitFor(() => expect(botState()).toBe(""));
    await waitFor(() => expect(groupState()).not.toContain("Waiting"));
  });

  it("takes the Approval's expiry from the record event", async () => {
    space.approvals.push({
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi",
      reason: "first_use_local",
      rule: null,
    });
    const view = await openChat();
    expect(view.container.querySelectorAll(".approval__actions button")).toHaveLength(2);
    record("neha.approval.expired", { approval: "a1", run: "r1" });
    await waitFor(() =>
      expect(element(view, ".approval__outcome").textContent).toContain("Approval expired"),
    );
    expect(view.container.querySelector(".approval__actions")).toBeNull();
  });
});
