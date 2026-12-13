// Standalone Boards in the browser client: the roster lists them, each opens
// as its own container with Tasks, Canvas, and Outputs, and its Grants,
// archive state, and search result never borrow a Chat or Group surface.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Approval,
  BoardView,
  Message,
  QuestionView,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { FakeCommands, fileOf, pageOf, space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  mobile,
  openChat,
  openSettingsSection,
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

useView();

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
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
    ],
    archived: false,
    ...overrides,
  };
}

function messageFixture(
  id: string,
  text: string,
  chat = "board1",
  overrides: Partial<Message> = {},
): Message {
  return {
    id,
    chat,
    author: { kind: "user", id: "u1" },
    acting: null,
    text,
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    run: null,
    file: null,
    ...overrides,
  };
}

function threadFixture(message: Message): ThreadSummary {
  return {
    thread: {
      id: message.id,
      chat: message.chat,
      author: message.author,
      preview: message.text.split("\n")[0] ?? "",
      created: message.at,
      created_seq: message.seq,
      reply_count: 0,
      latest: null,
      participants: [message.author],
      last_activity: message.at,
      last_activity_seq: message.seq,
    },
    status: "idle",
  };
}

function taskFixture(
  task: string,
  root: string,
  state: TaskView["state"],
  overrides: Partial<TaskView> = {},
): TaskView {
  return {
    task,
    group: "board1",
    root_message: root,
    thread: root,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state,
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: root,
    ...overrides,
  };
}

function approvalFixture(overrides: Partial<Approval> = {}): Approval {
  return {
    approval: "a1",
    run: "r1",
    bot: "b2",
    chat: "board1",
    thread: "m1",
    action: "act1",
    step: 1,
    tool: "shell",
    summary: "printf hi",
    reason: "first_use_local",
    path_style: "posix",
    acting: "u1",
    decided: null,
    expires_at: null,
    seq: "1",
    ...overrides,
  };
}

function questionFixture(overrides: Partial<QuestionView> = {}): QuestionView {
  return {
    question: "q1",
    answer: null,
    message: "m1",
    run: "r1",
    chat: "board1",
    bot: "b2",
    acting: "u1",
    step: 1,
    index: 0,
    call: "call1",
    input: { text: "Which environment?", options: ["Staging", "Production"] },
    decision: null,
    expired: false,
    expires_at: null,
    closed: false,
    seq: "1",
    ...overrides,
  };
}

// A Task waiting in one Thread, with the record messages the Thread shows.
function waitingBoard(task = taskFixture("t1", "m1", "blocked", { active_run: "r1" })) {
  space.boards = [boardFixture()];
  space.groupMessages = [messageFixture("m1", "Prep launch")];
  space.groupThreads = space.groupMessages.map(threadFixture);
  space.tasks = [task];
}

// Opens the one Task Thread on the Board.
async function openBoardTask(): Promise<View> {
  const view = await openBoard();
  await waitFor(() => expect(view.container.querySelector(".task-list__row")).toBeTruthy());
  flush(() => fireEvent.click(element(view, ".task-list__row")));
  await waitFor(() => expect(element(view, ".board-thread .page__titles h1")).toBeTruthy());
  return view;
}

// Opens one Board from the roster row the roster names.
async function openBoard(name = "Launch Board"): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(rosterRow(view, name)).toBeTruthy());
  flush(() => fireEvent.click(rosterRow(view, name)));
  await waitFor(() => expect(element(view, ".board-view .page__titles h1")).toBeTruthy());
  return view;
}

function foot(view: View, label: string): HTMLButtonElement {
  const found = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__work")].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} roster foot`);
  return found;
}

function tab(view: View, label: string): HTMLButtonElement {
  const found = [
    ...view.container.querySelectorAll<HTMLButtonElement>(".board-view__tabs button"),
  ].find((known) => known.textContent?.trim() === label);
  if (!found) throw new Error(`no ${label} Board tab`);
  return found;
}

describe("a standalone Board", () => {
  it("opens as its own container, not as a Chat or Group", async () => {
    mobile();
    space.boards = [boardFixture()];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .page__titles h1")).toBeTruthy());
    expect(element(view, ".board-view h1").textContent).toBe("Launch Board");
    // The Board is a step of the phone's history, so its system Back leaves
    // the Board instead of the app.
    expect(history.state?.view).toBe("board");
    expect(history.state?.board).toBe("board1");
    expect(view.container.querySelector(".chat__name--group")).toBeNull();
    expect(tab(view, "Tasks")).toBeTruthy();
    expect(tab(view, "Canvas")).toBeTruthy();
    expect(tab(view, "Outputs")).toBeTruthy();

    // The Board's own notification scope is the mute the header writes.
    flush(() => fireEvent.click(element(view, '.board-view [aria-label="Mute notifications"]')));
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "board", board: "board1" },
        muted: true,
      }),
    );

    // Back leaves the Board for the Boards surface, not for a Chat.
    const back = element<HTMLButtonElement>(view, ".board-view .page__back");
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(element(view, ".boards-page__list")).toBeTruthy());
    expect(history.state?.view).toBe("boards");
  });

  it("groups and filters Tasks, creates one, and replies in its Thread", async () => {
    space.extraBots = [space.otherBot];
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Wait on budget", "board1", { author: { kind: "bot", id: "b2" } }),
    ];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "ready", { tags: ["design"] }),
      taskFixture("t2", "m2", "blocked", { assignee: "b2" }),
    ];
    const view = await openBoard();

    await waitFor(() => expect(view.container.querySelectorAll(".task-list__row")).toHaveLength(2));
    const stateTitles = [...view.container.querySelectorAll(".task-list__state-title")].map(
      (known) => known.textContent,
    );
    expect(stateTitles.some((title) => title?.includes("Ready"))).toBe(true);
    expect(stateTitles.some((title) => title?.includes("Blocked"))).toBe(true);

    // The tag chips narrow the list without sending a command.
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (known) => known.textContent?.trim() === "design",
    );
    flush(() => fireEvent.click(design!));
    await waitFor(() => expect(view.container.querySelectorAll(".task-list__row")).toHaveLength(1));
    expect(element(view, ".task-list__row .task-list__title").textContent).toBe("Prep launch");

    // Opening the Task keeps the Board container and reads its Thread.
    flush(() => fireEvent.click(element(view, ".task-list__row")));
    await waitFor(() => expect(element(view, ".board-thread")).toBeTruthy());
    expect(element(view, ".board-thread .page__titles h1").textContent).toBe("Prep launch");
    await waitFor(() => expect(element(view, ".board-thread__input")).toBeTruthy());
    const reply = element<HTMLTextAreaElement>(view, ".board-thread__input");
    flush(() => fireEvent.input(reply, { target: { value: "On it" } }));
    flush(() => fireEvent.click(button(view, "Reply")));
    await waitFor(() =>
      expect(space.sent.at(-1)).toEqual(
        expect.objectContaining({ chat: "board1", text: "On it", reply_to: "m1" }),
      ),
    );
    await waitFor(() => expect(element(view, ".board-thread").textContent).toContain("On it"));

    // Back returns to the Task list, where a new Task is one form away.
    flush(() => fireEvent.click(element(view, ".board-thread .page__back")));
    await waitFor(() => expect(view.container.querySelector(".task-list")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "New Task")));
    const form = document.querySelector<HTMLElement>(".task-form");
    if (!form) throw new Error("no Task form");
    flush(() =>
      fireEvent.input(form.querySelector<HTMLTextAreaElement>("textarea")!, {
        target: { value: "Ship the Board" },
      }),
    );
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() =>
      expect(space.taskCreates.at(-1)).toEqual({
        group: "board1",
        text: "Ship the Board",
        assignee: null,
        tags: [],
        needs: [],
      }),
    );
  });

  it("edits members and Grants from the Board settings sheet", async () => {
    space.extraBots = [space.otherBot];
    space.boards = [boardFixture()];
    const view = await openBoard();

    flush(() => fireEvent.click(button(view, "Share")));
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());

    // Adding Grace grants Post; the sheet re-reads the Board and shows her row.
    const addUser = [...document.querySelectorAll<HTMLLabelElement>(".board-settings__pick")].find(
      (known) => known.textContent?.includes("Add a User"),
    );
    const select = addUser?.querySelector<HTMLSelectElement>("select");
    if (!select) throw new Error("no Add a User select");
    flush(() => fireEvent.change(select, { target: { value: "u2" } }));
    const add = [...document.querySelectorAll<HTMLButtonElement>(".board-settings__add button")].at(
      0,
    );
    flush(() => fireEvent.click(add!));
    await waitFor(() =>
      expect(space.boardGrants).toContainEqual({
        board: "board1",
        principal: { kind: "user", id: "u2" },
        role: "post",
      }),
    );

    // Changing her role is another immediate Grant write.
    const rowNamed = (name: string): HTMLElement => {
      const found = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
        (row) => row.textContent?.includes(name),
      );
      if (!found) throw new Error(`no ${name} Grant row`);
      return found;
    };
    await waitFor(() => expect(rowNamed("Grace")).toBeTruthy());
    await drain();
    flush(() =>
      fireEvent.change(rowNamed("Grace").querySelector<HTMLSelectElement>("select")!, {
        target: { value: "manage" },
      }),
    );
    await waitFor(() =>
      expect(space.boardGrants.at(-1)).toEqual({
        board: "board1",
        principal: { kind: "user", id: "u2" },
        role: "manage",
      }),
    );

    // Everyone may read; the Bot Grant is revoked from its own row.
    await waitFor(() =>
      expect(rowNamed("Everyone").querySelector<HTMLSelectElement>("select")).toBeTruthy(),
    );
    await drain();
    flush(() =>
      fireEvent.change(rowNamed("Everyone").querySelector<HTMLSelectElement>("select")!, {
        target: { value: "read" },
      }),
    );
    await waitFor(() =>
      expect(space.boardGrants.at(-1)).toEqual({
        board: "board1",
        principal: { kind: "everyone" },
        role: "read",
      }),
    );
    await waitFor(() => expect(rowNamed("Quill")).toBeTruthy());
    await drain();
    flush(() => fireEvent.click(rowNamed("Quill").querySelector<HTMLButtonElement>("button")!));
    await waitFor(() =>
      expect(space.boardGrantRevokes).toContainEqual({
        board: "board1",
        principal: { kind: "bot", id: "b2" },
      }),
    );

    // A refused Grant stays on screen with words the reader can act on.
    space.refuse.board_grant_set = new ProtocolError(
      "forbidden",
      "only a Board manager may change the Board",
    );
    await drain();
    flush(() =>
      fireEvent.change(rowNamed("Grace").querySelector<HTMLSelectElement>("select")!, {
        target: { value: "read" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".board-settings [role=alert]")?.textContent).toContain(
        "You do not have permission to change this Board.",
      ),
    );
  });

  it("lists its Pages and Files in Outputs and opens a Page", async () => {
    const page = pageOf({ id: "pg1", chat: "board1", title: "Launch plan", current_version: 2 });
    space.pages = [page];
    space.boards = [boardFixture()];
    space.boardOutputs = {
      board1: {
        pages: [{ ...page, shared: false }],
        files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })],
      },
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Outputs")));
    await waitFor(() =>
      expect(element(view, ".board-outputs__row").textContent).toContain("Launch plan"),
    );
    expect(element(view, ".board-outputs").textContent).toContain("plan.html");
    expect(element(view, ".board-outputs").textContent).toContain("Version 2");

    flush(() => fireEvent.click(element(view, ".board-outputs__row")));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(element<HTMLIFrameElement>(view, ".page-viewer__frame").src).toContain(
      "/api/pages/pg1/content",
    );
  });

  it("keeps a Canvas draft when a newer revision wins", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: [
        {
          doc: "Overview",
          revision: 3,
          content: "# Old plan",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Overview"));
    expect(element(view, ".board-canvas__read").textContent).toContain("Old plan");

    flush(() => fireEvent.click(button(view, "Edit")));
    const editor = element<HTMLTextAreaElement>(view, ".board-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# My plan" } }));
    // Another manager saves first; this reader's Save names revision 3.
    space.boardCanvases.board1 = [
      {
        ...space.boardCanvases.board1![0]!,
        revision: 4,
        content: "# Their plan",
      },
    ];
    flush(() => fireEvent.click(button(view, "Save")));
    await waitFor(() =>
      expect(element(view, ".board-canvas__conflict").textContent).toContain(
        "Someone saved a newer revision first",
      ),
    );
    expect(element(view, ".board-canvas__conflict").textContent).toContain("4");
    expect(element<HTMLTextAreaElement>(view, ".board-canvas__textarea").value).toBe("# My plan");

    flush(() => fireEvent.click(button(view, "Reload")));
    await waitFor(() =>
      expect(element(view, ".board-canvas__read").textContent).toContain("Their plan"),
    );
    expect(view.container.querySelector(".board-canvas__textarea")).toBeNull();
  });

  it("archives into a read-only Board and restores it", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = await openBoard();

    flush(() => fireEvent.click(button(view, "Archive")));
    flush(() => fireEvent.click(element(view, ".inline-confirm .btn--primary")));
    await waitFor(() => expect(space.boardArchives).toEqual([{ board: "board1", archived: true }]));
    await waitFor(() =>
      expect(element(view, ".board-view__note").textContent).toContain("archived"),
    );
    expect(view.container.querySelector(".board-view__tasks-head .btn--primary")).toBeNull();

    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas")).toBeTruthy());
    await waitFor(() => expect(element(view, ".board-canvas").textContent).toContain("read-only"));
    expect(view.container.querySelector(".board-canvas__new")).toBeNull();

    // Restore returns the controls the archive withheld.
    flush(() => fireEvent.click(button(view, "Restore")));
    await waitFor(() =>
      expect(space.boardArchives.at(-1)).toEqual({ board: "board1", archived: false }),
    );
    await waitFor(() => expect(view.container.querySelector(".board-view__note")).toBeNull());
    flush(() => fireEvent.click(tab(view, "Tasks")));
    await waitFor(() => expect(button(view, "New Task")).toBeTruthy());
  });

  it("keeps an archived Board's Thread and actions read-only", async () => {
    space.boards = [boardFixture({ archived: true })];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = renderApp();
    await waitFor(() => expect(button(view, "Archived")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Archived")));
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".task-list__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".task-list__row")));
    await waitFor(() =>
      expect(
        view.container.querySelector<HTMLTextAreaElement>(".board-thread__input"),
      ).toBeTruthy(),
    );
    expect(
      view.container.querySelector<HTMLTextAreaElement>(".board-thread__input")!.disabled,
    ).toBe(true);
    expect(
      view.container.querySelector<HTMLButtonElement>(
        '.board-thread__composer button[type="submit"]',
      )!.disabled,
    ).toBe(true);
    expect(
      [...view.container.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Edit Task",
      ),
    ).toBe(false);
    expect(
      [...view.container.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Cancel Task",
      ),
    ).toBe(false);
  });

  it("opens a Board from Search instead of treating it as a Chat or Group", async () => {
    space.boards = [boardFixture()];
    space.searchAnswers.launch = {
      groups: [
        {
          kind: "board",
          more: false,
          results: [
            {
              id: "board1",
              place: "board1",
              title: "Launch Board",
              at: "2026-01-01T00:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(entry!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "launch" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__body")?.textContent).toContain("Boards"),
    );
    const row = [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
      known.textContent?.includes("Launch Board"),
    );
    flush(() => fireEvent.click(row!));
    await waitFor(() => expect(element(view, ".board-view .page__titles h1")).toBeTruthy());
    expect(element(view, ".board-view h1").textContent).toBe("Launch Board");
    expect(document.querySelector(".search")).toBeNull();
    expect(view.container.querySelector(".chat__name--group")).toBeNull();
  });

  it("answers a Question in the Task Thread and reflects the resumed Task", async () => {
    waitingBoard();
    space.questions = [questionFixture()];
    const view = await openBoardTask();
    await waitFor(() => expect(element(view, ".board-thread__requests .question")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Staging" })));
    flush(() => fireEvent.click(button(view, "Send")));
    await waitFor(() =>
      expect(space.questionDecisions).toContainEqual({
        question: "q1",
        decision: { kind: "answered", text: "Staging", option: 0 },
      }),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".board-thread__requests .question")).toBeNull(),
    );

    // The Space resumes the Run; the Board shows the Task it returns to.
    space.tasks = space.tasks.map((task) =>
      task.task === "t1" ? { ...task, state: "claimed" as const } : task,
    );
    record("neha.task.state_changed", { task: "t1", state: "claimed", by: "u1" });
    await waitFor(() =>
      expect(element(view, ".board-thread .state-pill").textContent).toContain("Claimed"),
    );
  });

  it("allows and denies an Approval in the Task Thread", async () => {
    waitingBoard();
    space.approvals = [
      approvalFixture({ approval: "a1" }),
      approvalFixture({ approval: "a2", action: "act2", reason: "rule", rule: "rule1" }),
    ];
    const view = await openBoardTask();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-thread__requests .approval")).toHaveLength(2),
    );

    flush(() => fireEvent.click(button(view, "Allow once")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({ approval: "a1", allow: true, lasting: false }),
    );
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-thread__requests .approval")).toHaveLength(1),
    );
    flush(() => fireEvent.click(button(view, "Deny")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({ approval: "a2", allow: false, lasting: false }),
    );
  });

  it("declines a Credential request in the Task Thread", async () => {
    waitingBoard();
    const view = await openBoardTask();
    record("neha.vault.requested", {
      request: "vr1",
      run: "r1",
      chat: "board1",
      bot: "b2",
      acting: "u1",
      step: 1,
      index: 0,
      call: "c1",
      kind: "secret",
      name: "API_KEY",
      label: "API key",
      purpose: "Call the API",
    });
    await waitFor(() =>
      expect(view.container.querySelector(".board-thread__requests .credential")).toBeTruthy(),
    );
    flush(() => fireEvent.click(button(view, "Open")));
    flush(() => fireEvent.click(button(view, "Not now")));
    await waitFor(() => expect(space.vaultDeclines).toContain("vr1"));
  });

  it("answers a Control request with Not now in the Task Thread", async () => {
    waitingBoard(taskFixture("t1", "m1", "blocked", { active_run: "r1" }));
    space.runs.r1 = { status: "waiting" };
    space.waiting.r1 = {
      reason: "takeover",
      text: "Open the payment window",
      answer: null,
      request: "req1",
    };
    const view = await openBoardTask();
    await waitFor(() => expect(element(view, ".board-thread__requests .takeover")).toBeTruthy());
    // A browser without the Bot's Screen can withdraw the request, not accept it.
    expect(button(view, "Take control").disabled).toBe(true);
    flush(() => fireEvent.click(button(view, "Not now")));
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r1", request: "req1", take_control: false }]),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".board-thread__requests .takeover")).toBeNull(),
    );
  });

  it("edits a Board Task through the shared Task form", async () => {
    waitingBoard(taskFixture("t1", "m1", "ready"));
    const view = await openBoardTask();
    flush(() => fireEvent.click(button(view, "Edit Task")));
    const form = document.querySelector<HTMLElement>(".task-form");
    if (!form) throw new Error("no Task form");
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="task_tags"]')!, {
        target: { value: "ops, release" },
      }),
    );
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() =>
      expect(space.taskUpdates).toContainEqual({ task: "t1", tags: ["ops", "release"] }),
    );
  });

  it("cancels a Board Task as a manager who does not own it", async () => {
    // The caller manages the Board but does not own this Task.
    space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
      }),
    ];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready", { owner: "u2" })];
    const view = await openBoardTask();
    flush(() => fireEvent.click(button(view, "Cancel Task")));
    expect(space.taskCancels).toEqual([]);
    flush(() => fireEvent.click(element(view, ".inline-confirm .btn--danger")));
    await waitFor(() => expect(space.taskCancels).toEqual(["t1"]));
    view.unmount();
  });

  it("offers a completed Board Task's owner the reopen", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t2", "m1", "completed")];
    const view = await openBoard();
    await waitFor(() => expect(element(view, ".task-list__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".task-list__row")));
    await waitFor(() => expect(button(view, "Reopen Task")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Reopen Task")));
    await waitFor(() => expect(space.taskReopens).toEqual(["t2"]));
    view.unmount();
  });

  it("lets a Post member edit the Canvas", async () => {
    space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "post" }],
      }),
    ];
    space.boardCanvases = {
      board1: [
        {
          doc: "Overview",
          revision: 1,
          content: "# Draft",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u2" },
        },
      ],
    };
    const view = await openBoard();
    expect(element(view, ".board-view__actions").textContent).not.toContain("Share");
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Overview"));
    flush(() => fireEvent.click(button(view, "Edit")));
    const editor = element<HTMLTextAreaElement>(view, ".board-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# Published" } }));
    flush(() => fireEvent.click(button(view, "Save")));
    await waitFor(() => expect(space.boardCanvases.board1![0]?.content).toBe("# Published"));
    await waitFor(() =>
      expect(element(view, ".board-canvas__read").textContent).toContain("Published"),
    );
  });

  it("keeps a Board read error on screen instead of showing a Chat", async () => {
    space.boards = [boardFixture()];
    space.refuse.board_show = new ProtocolError("not_found", "no such Board");
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() =>
      expect(element(view, ".boards-page__empty").textContent).toContain(
        "This Board is not available to you.",
      ),
    );
    expect(view.container.querySelector(".board-view__tabs")).toBeNull();
    expect(view.container.querySelector(".chat")).toBeNull();
    // A refused read offers a retry, and the Boards list stays one step away.
    const recovery = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".boards-page__empty button"),
    ];
    expect(recovery.map((known) => known.textContent?.trim())).toContain("Try again");
    expect(recovery.map((known) => known.textContent?.trim())).toContain("All Boards");
  });
  it("opens a Board Message from Search at its Thread", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    space.searchAnswers.launch = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            {
              id: "m1",
              place: "board1",
              message: "m1",
              snippet: "Prep launch",
              at: "2026-01-01T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(entry!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "launch" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__body")?.textContent).toContain("Messages"),
    );
    const row = [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
      known.textContent?.includes("Prep launch"),
    );
    flush(() => fireEvent.click(row!));
    await waitFor(() => expect(element(view, ".board-thread .page__titles h1")).toBeTruthy());
    expect(element(view, ".board-view h1").textContent).toBe("Launch Board");
    expect(element(view, ".board-thread .page__titles h1").textContent).toBe("Prep launch");
    expect(document.querySelector(".search")).toBeNull();
  });

  it("opens a Board File from Search in Outputs", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    space.boardOutputs = {
      board1: { pages: [], files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })] },
    };
    space.searchAnswers.plan = {
      groups: [
        {
          kind: "file",
          more: false,
          results: [
            {
              id: "lf1",
              place: "board1",
              message: "m1",
              title: "plan.html",
              snippet: "plan",
              at: "2026-01-01T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(entry!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "plan" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__body")?.textContent).toContain("Files"),
    );
    const row = [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
      known.textContent?.includes("plan.html"),
    );
    flush(() => fireEvent.click(row!));
    await waitFor(() => expect(view.container.querySelector(".board-view")).toBeTruthy());
    flush();
    await waitFor(() =>
      expect(view.container.querySelector(".board-outputs__file.is-focused")).toBeTruthy(),
    );
    expect(element(view, ".board-view__tabs [aria-pressed=true]").textContent).toBe("Outputs");
    expect(document.querySelector(".search")).toBeNull();
  });

  it("shows a Board read failure with a Retry that recovers", async () => {
    space.boards = [boardFixture()];
    space.refuse.board_show = new ProtocolError("unavailable", "Board show unavailable");
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(view.container.querySelector(".board-view__recover")).toBeTruthy());
    space.refuse.board_show = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() =>
      expect(element(view, ".board-view .page__titles h1").textContent).toBe("Launch Board"),
    );
  });

  it("manages an archived Board's name and Grants without restoring it", async () => {
    space.boards = [boardFixture({ archived: true })];
    space.extraBots = [space.otherBot];
    const view = renderApp();
    await waitFor(() => expect(button(view, "Archived")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Archived")));
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .page__titles h1")).toBeTruthy());
    expect(element(view, ".board-view__note").textContent).toContain("archived");
    flush(() => fireEvent.click(button(view, "Share")));
    const name = view.baseElement.querySelector<HTMLInputElement>('input[name="settings_name"]')!;
    expect(name.disabled).toBe(false);
    flush(() => fireEvent.input(name, { target: { value: "Renamed Board" } }));
    flush(() =>
      fireEvent.submit(view.baseElement.querySelector<HTMLFormElement>(".board-settings__form")!),
    );
    await waitFor(() => expect(space.boardUpdates.at(-1)?.name).toBe("Renamed Board"));
    expect(space.boardArchives).toEqual([]);

    await drain();
    const botRow = [
      ...view.baseElement.querySelectorAll<HTMLElement>(".board-settings__grant"),
    ].find((row) => row.textContent?.includes("Quill"));
    const remove = [...(botRow?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (known) => known.textContent?.trim() === "Remove",
    );
    expect(remove).toBeTruthy();
    await waitFor(() => expect((remove as HTMLButtonElement).disabled).toBe(false));
    flush(() => fireEvent.click(remove!));
    await waitFor(() =>
      expect(space.boardGrantRevokes.at(-1)).toEqual({
        board: "board1",
        principal: { kind: "bot", id: "b2" },
      }),
    );
  });

  it("shows a Canvas document creation failure in its form", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: [
        {
          doc: "Overview",
          revision: 1,
          content: "# Draft",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Overview"));
    flush(() => fireEvent.click(button(view, "New document")));
    const name = element<HTMLInputElement>(view, 'input[name="canvas_doc_name"]');
    flush(() => fireEvent.input(name, { target: { value: "Overview" } }));
    flush(() => fireEvent.click(button(view, "Create")));
    await waitFor(() =>
      expect(element(view, ".board-canvas__create [role=alert]").textContent).toContain(
        "already exists",
      ),
    );
    expect(view.container.querySelector(".board-canvas__create")).toBeTruthy();
    flush(() => fireEvent.input(name, { target: { value: "Plan" } }));
    flush(() => fireEvent.click(button(view, "Create")));
    await waitFor(() =>
      expect(space.boardCanvases.board1?.some((doc) => doc.doc === "Plan")).toBe(true),
    );
  });

  it("opens an All Tasks Board Task at its Thread", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = await openChat();
    flush(() => fireEvent.click(button(view, "All Tasks")));
    await waitFor(() => expect(element(view, ".task-list__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".task-list__row")));
    await waitFor(() =>
      expect(element(view, ".board-thread .page__titles h1").textContent).toBe("Prep launch"),
    );
    expect(element(view, ".board-view h1").textContent).toBe("Launch Board");
  });

  it("does not answer another member's audience Approval in a Board Thread", async () => {
    waitingBoard();
    space.extraBots = [space.otherBot];
    space.groupApprovals = [
      {
        approval: "a1",
        conversation: "board1",
        thread: "m1",
        bot: "b2",
        tool: "shell",
        summary: "deploy production",
        cautions: [],
        reason: "space_management",
        waiting_on: "u2",
        decided: null,
        can_answer: false,
      },
    ];
    const view = await openBoardTask();
    await waitFor(() => expect(element(view, ".board-thread .approval--group")).toBeTruthy());
    const card = element(view, ".board-thread .approval--group");
    expect(card.textContent).toContain("Quill");
    expect(card.textContent).not.toContain("Allow once");
    expect(
      view.container.querySelector(".board-thread .approval--group .approval__actions"),
    ).toBeNull();
  });

  it("grants Post when a claimant Bot is not yet a Board member", async () => {
    space.extraBots = [space.thirdBot];
    space.boards = [boardFixture()];
    const view = await openBoard();
    flush(() => fireEvent.click(button(view, "Share")));
    const label = [...view.baseElement.querySelectorAll<HTMLLabelElement>("label")].find((known) =>
      known.textContent?.includes("Sage"),
    );
    const checkbox = label?.querySelector<HTMLInputElement>('input[type="checkbox"]');
    expect(checkbox).toBeTruthy();
    flush(() => fireEvent.click(checkbox!));
    await waitFor(() =>
      expect(space.boardGrants.at(-1)).toEqual({
        board: "board1",
        principal: { kind: "bot", id: "b3" },
        role: "post",
      }),
    );
  });

  it("clears an armed delete when the reader opens another Board", async () => {
    space.boards = [boardFixture(), boardFixture({ board: "board2", name: "Second Board" })];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view h1")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Delete Board")));
    expect(element(view, ".inline-confirm")).toBeTruthy();
    flush(() => fireEvent.click(rosterRow(view, "Second Board")));
    await waitFor(() =>
      expect(element(view, ".board-view .page__titles h1").textContent).toBe("Second Board"),
    );
    expect(view.container.querySelector(".inline-confirm")).toBeNull();
  });

  it("creates, renames, and deletes a Board from the Boards surface", async () => {
    space.extraBots = [space.otherBot];
    const view = renderApp();
    await waitFor(() => expect(foot(view, "Boards")).toBeTruthy());
    flush(() => fireEvent.click(foot(view, "Boards")));
    await waitFor(() => expect(element(view, ".boards-page")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "New Board")));
    const form = view.baseElement.querySelector<HTMLFormElement>(".board-form form")!;
    expect(form).toBeTruthy();
    const name = form.querySelector<HTMLInputElement>('input[name="board_name"]')!;
    flush(() => fireEvent.input(name, { target: { value: "Delivery" } }));
    const quill = [...form.querySelectorAll<HTMLLabelElement>("label")].find((known) =>
      known.textContent?.includes("Quill"),
    );
    flush(() => fireEvent.click(quill!.querySelector("input")!));
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(space.boardCreates.at(-1)?.name).toBe("Delivery"));
    await waitFor(() => expect(rosterRow(view, "Delivery")).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Delivery")));
    await waitFor(() => expect(element(view, ".board-view h1").textContent).toBe("Delivery"));
    flush(() => fireEvent.click(button(view, "Share")));
    const settings = view.baseElement.querySelector<HTMLFormElement>(".board-settings__form")!;
    const settingsName = settings.querySelector<HTMLInputElement>('input[name="settings_name"]')!;
    flush(() => fireEvent.input(settingsName, { target: { value: "Launch Delivery" } }));
    flush(() => fireEvent.submit(settings));
    await waitFor(() => expect(space.boardUpdates.at(-1)?.name).toBe("Launch Delivery"));
    flush(() => fireEvent.click(button(view, "Close")));
    await drain();
    flush(() => fireEvent.click(button(view, "Delete Board")));
    flush(() => fireEvent.click(element(view, ".inline-confirm .btn--danger")));
    await waitFor(() => expect(space.boardDeletes).toHaveLength(1));
    await waitFor(() =>
      expect(
        [...view.container.querySelectorAll(".roster__name")].map((known) => known.textContent),
      ).not.toContain("Launch Delivery"),
    );
  });

  it("keeps a failed Board list with a Retry that recovers", async () => {
    space.boards = [boardFixture()];
    space.refuse.board_list = new ProtocolError("unavailable", "Board list unavailable");
    const view = renderApp();
    await waitFor(() => expect(foot(view, "Boards")).toBeTruthy());
    flush(() => fireEvent.click(foot(view, "Boards")));
    await waitFor(() =>
      expect(
        view.container.querySelector(".boards-page__empty[role=alert]")?.textContent,
      ).toBeTruthy(),
    );
    space.refuse.board_list = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
  });

  it("removes a Bot's claim when the create form unchecks it", async () => {
    space.extraBots = [space.otherBot];
    const view = renderApp();
    await waitFor(() => expect(foot(view, "Boards")).toBeTruthy());
    flush(() => fireEvent.click(foot(view, "Boards")));
    await waitFor(() => expect(button(view, "New Board")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "New Board")));
    const form = view.baseElement.querySelector<HTMLFormElement>(".board-form form")!;
    const quill = [...form.querySelectorAll<HTMLLabelElement>("label")].find((known) =>
      known.textContent?.includes("Quill"),
    );
    const check = quill!.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    flush(() => fireEvent.click(check));
    flush(() => fireEvent.click(check));
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="board_name"]')!, {
        target: { value: "No Quill" },
      }),
    );
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(space.boardCreates.at(-1)?.name).toBe("No Quill"));
    expect(space.boardCreates.at(-1)?.bots).toEqual([]);
    expect(space.boardCreates.at(-1)?.claimants).toEqual([]);
  });

  it("marks a Board that waits on the reader in the roster", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    space.questions = [questionFixture()];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    await waitFor(() =>
      expect(rosterRow(view, "Launch Board").textContent).toContain("Waiting on you"),
    );
    expect(rosterRow(view, "Launch Board").querySelector("[data-board-waiting=true]")).toBeTruthy();
  });

  it("makes a Board Task Thread its own phone history step", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".task-list__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".task-list__row")));
    await waitFor(() => expect(element(view, ".board-thread")).toBeTruthy());
    expect(history.state?.boardTask).toBe("t1");
    history.back();
    await waitFor(() => expect(view.container.querySelector(".board-thread")).toBeNull());
    await waitFor(() => expect(element(view, ".board-view__tabs")).toBeTruthy());
    expect(history.state?.boardTask ?? null).toBeNull();
    expect(history.state?.view).toBe("board");
  });
  it("opens a Board Message from Search while the Board list is still in flight", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    let release!: () => void;
    space.holds.board_list = [new Promise<void>((resolve) => (release = resolve))];
    space.searchAnswers.launch = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            {
              id: "m1",
              place: "board1",
              message: "m1",
              snippet: "Prep launch",
              at: "2026-01-01T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(entry!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "launch" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__body")?.textContent).toContain("Messages"),
    );
    flush(() =>
      fireEvent.click(
        [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
          known.textContent?.includes("Prep launch"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".board-thread .page__titles h1")).toBeTruthy());
    release();
    await drain();
  });

  it("opens a Board Message from Search while the Board list is unavailable", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    space.refuse.board_list = new ProtocolError("unavailable", "Board list unavailable");
    space.searchAnswers.launch = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            {
              id: "m1",
              place: "board1",
              message: "m1",
              snippet: "Prep launch",
              at: "2026-01-01T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(entry!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "launch" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__body")?.textContent).toContain("Messages"),
    );
    flush(() =>
      fireEvent.click(
        [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
          known.textContent?.includes("Prep launch"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".board-thread .page__titles h1")).toBeTruthy());
    expect(element(view, ".board-thread .page__titles h1").textContent).toBe("Prep launch");
  });

  it("opens a Board Canvas Search result at its document", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: [
        {
          doc: "Overview",
          revision: 1,
          content: "# Plan",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    space.searchAnswers.plan = {
      groups: [
        {
          kind: "board",
          more: false,
          results: [
            {
              id: "board1",
              place: "board1",
              title: "Launch Board / Overview",
              snippet: "Plan",
              at: "2026-01-01T08:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(entry!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "plan" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__row")?.textContent).toContain("Overview"),
    );
    flush(() =>
      fireEvent.click(
        [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
          known.textContent?.includes("Overview"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Overview"));
    expect(element(view, ".board-view__tabs [aria-pressed=true]").textContent).toBe("Canvas");
  });

  it("keeps a Board Thread when Settings closes over it", async () => {
    mobile();
    waitingBoard();
    const view = await openBoardTask();
    await openSettingsSection(view, "Account");
    await waitFor(() => expect(document.querySelector(".settings")).toBeTruthy());
    expect(history.state?.boardTask).toBe("t1");
    history.back();
    await waitFor(() => expect(document.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(element(view, ".board-thread")).toBeTruthy());
    expect(history.state?.boardTask).toBe("t1");
  });

  it("marks a Board whose Run waits for a takeover in the roster", async () => {
    space.boards = [boardFixture()];
    space.extraBots = [space.otherBot];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "blocked", { active_run: "r1", claimed_by: "b2" })];
    space.waiting.r1 = {
      reason: "takeover",
      text: "Open the payment window",
      answer: null,
      request: "req1",
    };
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    await waitFor(() =>
      expect(rosterRow(view, "Launch Board").textContent).toContain("Waiting on you"),
    );
  });

  it("hides Board Task actions from an owner demoted to Read", async () => {
    space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
      }),
    ];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "completed", { owner: "u1" })];
    const view = await openBoard();
    await waitFor(() => expect(element(view, ".task-list__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".task-list__row")));
    await waitFor(() => expect(element(view, ".board-thread")).toBeTruthy());
    const labels = [...view.container.querySelectorAll("button")].map((known) =>
      known.textContent?.trim(),
    );
    expect(labels).not.toContain("Edit Task");
    expect(labels).not.toContain("Cancel Task");
    expect(labels).not.toContain("Reopen Task");
    // The command surface agrees with the hidden controls.
    await expect(new FakeCommands().command("task_reopen", { task: "t1" })).rejects.toThrow(
      /cannot post/i,
    );
  });

  it("opens the Bot's Chat from a Control request", async () => {
    waitingBoard(taskFixture("t1", "m1", "blocked", { active_run: "r1", claimed_by: "b2" }));
    space.extraBots = [space.otherBot];
    space.runs.r1 = { status: "waiting" };
    space.waiting.r1 = {
      reason: "takeover",
      text: "Open the payment window",
      answer: null,
      request: "req1",
    };
    const view = await openBoardTask();
    await waitFor(() => expect(element(view, ".board-thread__requests .takeover")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "View the Screen in the Bot's Chat")));
    await waitFor(() => expect(space.chatOpens).toContain("b2"));
    await waitFor(() => expect(view.container.querySelector(".board-view")).toBeNull());
  });

  it("returns through the Board when an All Tasks Thread goes Back on a phone", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = renderApp();
    await waitFor(() => expect(foot(view, "All Tasks")).toBeTruthy());
    flush(() => fireEvent.click(foot(view, "All Tasks")));
    await waitFor(() => expect(element(view, ".task-list__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".task-list__row")));
    await waitFor(() => expect(element(view, ".board-thread")).toBeTruthy());
    expect(history.state?.boardTask).toBe("t1");
    history.back();
    await waitFor(() => expect(view.container.querySelector(".board-thread")).toBeNull());
    await waitFor(() => expect(element(view, ".board-view__tabs")).toBeTruthy());
    expect(history.state?.view).toBe("board");
    history.back();
    await waitFor(() => expect(history.state?.view).toBe("all-tasks"));
  });
  it("matches a Canvas Search result by its exact displayed name", async () => {
    space.boards = [boardFixture({ name: "Launch / 2026" })];
    space.boardCanvases = {
      board1: [
        {
          doc: "Plan / Q1",
          revision: 1,
          content: "# Plan",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    space.searchAnswers.plan = {
      groups: [
        {
          kind: "board",
          more: false,
          results: [
            {
              id: "board1",
              place: "board1",
              title: "Launch / 2026 / Plan / Q1",
              snippet: "Plan",
              at: "2026-01-01T08:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(entry!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "plan" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__row")?.textContent).toContain("Plan / Q1"),
    );
    flush(() =>
      fireEvent.click(
        [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
          known.textContent?.includes("Plan / Q1"),
        )!,
      ),
    );
    await waitFor(() =>
      expect(element(view, ".board-canvas__title").textContent).toBe("Plan / Q1"),
    );
  });

  it("leaves a Board-name Search result at the Canvas root", async () => {
    space.boards = [boardFixture({ name: "Launch / 2026" })];
    space.boardCanvases = {
      board1: [
        {
          doc: "Plan / Q1",
          revision: 1,
          content: "# Plan",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    space.searchAnswers.launch = {
      groups: [
        {
          kind: "board",
          more: false,
          results: [
            {
              id: "board1",
              place: "board1",
              title: "Launch / 2026",
              at: "2026-01-01T08:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(entry!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "launch" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__row")?.textContent).toContain("Launch / 2026"),
    );
    flush(() =>
      fireEvent.click(
        [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
          known.textContent?.includes("Launch / 2026"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".board-canvas__blank")).toBeTruthy());
    expect(view.container.querySelector(".board-canvas__title")).toBeNull();
    expect(element(view, ".board-view__tabs [aria-pressed=true]").textContent).toBe("Canvas");

    // Leaving and returning to Canvas keeps the root the Search result left.
    flush(() => fireEvent.click(tab(view, "Tasks")));
    await waitFor(() => expect(view.container.querySelector(".board-canvas")).toBeNull());
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__blank")).toBeTruthy());
    expect(view.container.querySelector(".board-canvas__title")).toBeNull();
  });

  it("keeps a document the reader chose after a focused Search result", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: [
        {
          doc: "Overview",
          revision: 1,
          content: "# Overview",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
        {
          doc: "Notes",
          revision: 1,
          content: "# Notes",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    space.searchAnswers.overview = {
      groups: [
        {
          kind: "board",
          more: false,
          results: [
            {
              id: "board1",
              place: "board1",
              title: "Launch Board / Overview",
              snippet: "Overview",
              at: "2026-01-01T08:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(entry!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "overview" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__row")?.textContent).toContain("Overview"),
    );
    flush(() =>
      fireEvent.click(
        [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
          known.textContent?.includes("Overview"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Overview"));
    const notes = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".board-canvas__document"),
    ].find((known) => known.textContent?.includes("Notes"));
    flush(() => fireEvent.click(notes!));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Notes"));
    record("neha.board.updated", { board: "board1", name: "Launch Board" });
    await drain();
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Notes"));

    // Leaving the Canvas tab and coming back keeps the document the reader
    // chose, not the Search target or the first document.
    flush(() => fireEvent.click(tab(view, "Tasks")));
    await waitFor(() => expect(view.container.querySelector(".board-canvas")).toBeNull());
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Notes"));

    // A second Search for the same title is a new request and locates it again.
    const again = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(again!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "overview" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__row")?.textContent).toContain("Overview"),
    );
    flush(() =>
      fireEvent.click(
        [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
          known.textContent?.includes("Overview"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Overview"));
  });
  it("keeps a Chat Message's preview while the Board list is unavailable", async () => {
    space.boards = [boardFixture()];
    space.refuse.board_list = new ProtocolError("unavailable", "Board list unavailable");
    const view = await openChat();
    record("neha.message.added", {
      chat: "h1",
      message: "mx",
      text: "Plain hello",
      file: null,
      run: null,
    });
    await waitFor(() =>
      expect(
        [...view.container.querySelectorAll(".roster__preview")].some((known) =>
          known.textContent?.includes("Plain hello"),
        ),
      ).toBe(true),
    );
  });
  it("does not let an old Canvas read select a document in the new Board", async () => {
    space.boards = [boardFixture(), boardFixture({ board: "board2", name: "Second Board" })];
    space.boardCanvases = {
      board1: [
        {
          doc: "Old doc",
          revision: 1,
          content: "# Old",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
      board2: [
        {
          doc: "Second doc",
          revision: 1,
          content: "# Second",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    let release!: () => void;
    space.holds.board_canvas_read = [new Promise<void>((resolve) => (release = resolve))];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view h1")).toBeTruthy());
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas")).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Second Board")));
    await waitFor(() =>
      expect(element(view, ".board-view .page__titles h1").textContent).toBe("Second Board"),
    );
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() =>
      expect(element(view, ".board-canvas__title").textContent).toBe("Second doc"),
    );

    release();
    await drain();
    expect(element(view, ".board-canvas__title").textContent).toBe("Second doc");
  });
  it("retires a pending document read when a Search miss clears the selection", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: [
        {
          doc: "Old doc",
          revision: 1,
          content: "# Old",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
        {
          doc: "Second doc",
          revision: 1,
          content: "# Second",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Old doc"));

    let release!: () => void;
    space.holds.board_canvas_read = [new Promise<void>((resolve) => (release = resolve))];
    const second = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".board-canvas__document"),
    ].find((known) => known.textContent?.includes("Second doc"));
    flush(() => fireEvent.click(second!));

    space.searchAnswers.launch = {
      groups: [
        {
          kind: "board",
          more: false,
          results: [
            {
              id: "board1",
              place: "board1",
              title: "Launch Board",
              at: "2026-01-01T08:00:00.000Z",
            },
          ],
        },
      ],
    };
    const search = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(search!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "launch" },
      }),
    );
    await waitFor(() => expect(document.querySelector(".search__row")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector<HTMLButtonElement>(".search__row")!));
    await waitFor(() => expect(element(view, ".board-canvas__blank")).toBeTruthy());

    release();
    await drain();
    expect(element(view, ".board-canvas__blank")).toBeTruthy();
    expect(view.container.querySelector(".board-canvas__title")).toBeNull();
  });
  it("does not write a saved Canvas document back after a Search miss clears it", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: [
        {
          doc: "Old doc",
          revision: 1,
          content: "# Old",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Old doc"));
    flush(() => fireEvent.click(button(view, "Edit")));
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".board-canvas__textarea"), {
        target: { value: "# New" },
      }),
    );
    let release!: () => void;
    space.holds.board_canvas_save = [new Promise<void>((resolve) => (release = resolve))];
    flush(() => fireEvent.click(button(view, "Save")));

    space.searchAnswers.launch = {
      groups: [
        {
          kind: "board",
          more: false,
          results: [
            {
              id: "board1",
              place: "board1",
              title: "Launch Board",
              at: "2026-01-01T08:00:00.000Z",
            },
          ],
        },
      ],
    };
    const search = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(search!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "launch" },
      }),
    );
    await waitFor(() => expect(document.querySelector(".search__row")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector<HTMLButtonElement>(".search__row")!));
    await waitFor(() => expect(element(view, ".board-canvas__blank")).toBeTruthy());

    release();
    await drain();
    expect(element(view, ".board-canvas__blank")).toBeTruthy();
    expect(view.container.querySelector(".board-canvas__title")).toBeNull();
  });

  it("does not select a created Canvas document after a Search miss clears the Canvas", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: [
        {
          doc: "Old doc",
          revision: 1,
          content: "# Old",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Old doc"));
    flush(() => fireEvent.click(button(view, "New document")));
    flush(() =>
      fireEvent.input(element<HTMLInputElement>(view, 'input[name="canvas_doc_name"]'), {
        target: { value: "Fresh" },
      }),
    );
    let release!: () => void;
    space.holds.board_canvas_save = [new Promise<void>((resolve) => (release = resolve))];
    flush(() => fireEvent.click(button(view, "Create")));

    space.searchAnswers.launch = {
      groups: [
        {
          kind: "board",
          more: false,
          results: [
            {
              id: "board1",
              place: "board1",
              title: "Launch Board",
              at: "2026-01-01T08:00:00.000Z",
            },
          ],
        },
      ],
    };
    const search = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(search!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "launch" },
      }),
    );
    await waitFor(() => expect(document.querySelector(".search__row")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector<HTMLButtonElement>(".search__row")!));
    await waitFor(() => expect(element(view, ".board-canvas__blank")).toBeTruthy());

    release();
    await drain();
    expect(element(view, ".board-canvas__blank")).toBeTruthy();
    expect(view.container.querySelector(".board-canvas__title")).toBeNull();
  });
  it("opens a document created while the Canvas is at the Search-miss root", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: [
        {
          doc: "Old doc",
          revision: 1,
          content: "# Old",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Old doc"));

    space.searchAnswers.launch = {
      groups: [
        {
          kind: "board",
          more: false,
          results: [
            {
              id: "board1",
              place: "board1",
              title: "Launch Board",
              at: "2026-01-01T08:00:00.000Z",
            },
          ],
        },
      ],
    };
    const search = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
    flush(() => fireEvent.click(search!));
    await waitFor(() => expect(document.querySelector(".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search__input")!, {
        target: { value: "launch" },
      }),
    );
    await waitFor(() => expect(document.querySelector(".search__row")).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector<HTMLButtonElement>(".search__row")!));
    await waitFor(() => expect(element(view, ".board-canvas__blank")).toBeTruthy());

    flush(() => fireEvent.click(button(view, "New document")));
    flush(() =>
      fireEvent.input(element<HTMLInputElement>(view, 'input[name="canvas_doc_name"]'), {
        target: { value: "Fresh" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Create")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Fresh"));
  });

  it("keeps a manually selected document when a pending Create returns", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: [
        {
          doc: "Old doc",
          revision: 1,
          content: "# Old",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
        {
          doc: "Second doc",
          revision: 1,
          content: "# Second",
          updated_at: "2026-01-01T08:00:00.000Z",
          updated_by: { kind: "user", id: "u1" },
        },
      ],
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Old doc"));
    flush(() => fireEvent.click(button(view, "New document")));
    flush(() =>
      fireEvent.input(element<HTMLInputElement>(view, 'input[name="canvas_doc_name"]'), {
        target: { value: "Fresh" },
      }),
    );
    let release!: () => void;
    space.holds.board_canvas_save = [new Promise<void>((resolve) => (release = resolve))];
    flush(() => fireEvent.click(button(view, "Create")));

    const second = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".board-canvas__document"),
    ].find((known) => known.textContent?.includes("Second doc"));
    flush(() => fireEvent.click(second!));
    await waitFor(() =>
      expect(element(view, ".board-canvas__title").textContent).toBe("Second doc"),
    );

    release();
    await drain();
    await waitFor(() =>
      expect(element(view, ".board-canvas__title").textContent).toBe("Second doc"),
    );
  });
});
