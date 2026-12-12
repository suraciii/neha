// Standalone Boards in the browser client: the roster lists them, each opens
// as its own container with Tasks, Canvas, and Outputs, and its Grants,
// archive state, and search result never borrow a Chat or Group surface.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { BoardView, Message, TaskView, ThreadSummary } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { fileOf, pageOf, space } from "@/test/fakeSpace";
import {
  button,
  drain,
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

// Opens one Board from the roster row the roster names.
async function openBoard(name = "Launch Board"): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(rosterRow(view, name)).toBeTruthy());
  flush(() => fireEvent.click(rosterRow(view, name)));
  await waitFor(() => expect(element(view, ".board-view .page__titles h1")).toBeTruthy());
  return view;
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
    await waitFor(() => expect(element(view, ".search__input")).toBeTruthy());
    flush(() =>
      fireEvent.input(element<HTMLInputElement>(view, ".search__input"), {
        target: { value: "launch" },
      }),
    );
    await waitFor(() => expect(element(view, ".search__body").textContent).toContain("Boards"));
    const row = [...view.container.querySelectorAll<HTMLButtonElement>(".search__row")].find(
      (known) => known.textContent?.includes("Launch Board"),
    );
    flush(() => fireEvent.click(row!));
    await waitFor(() => expect(element(view, ".board-view .page__titles h1")).toBeTruthy());
    expect(element(view, ".board-view h1").textContent).toBe("Launch Board");
    expect(view.container.querySelector(".search")).toBeNull();
    expect(view.container.querySelector(".chat__name--group")).toBeNull();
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
    expect(view.container.querySelector(".chat__name-group")).toBeNull();
    // The Boards list stays one step away.
    expect(element(view, ".boards-page__empty button").textContent).toBe("All Boards");
    record("neha.board.updated", { board: "board1", name: "Launch Board" });
  });
});
